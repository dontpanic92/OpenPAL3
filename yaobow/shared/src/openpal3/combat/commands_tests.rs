use super::*;
use crate::openpal3::{
    combat::{
        battle::{AttackOutcome, PhysicalActor},
        timeline::Opening,
    },
    states::{
        magic::MagicState,
        stats::{Attributes, Resources},
    },
};

fn battle() -> BattleState {
    let actor = || {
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
    };
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(actor());
    actors[5] = Some(actor());
    BattleState::new(actors, Opening::PartyReady, 1, 0)
}

#[test]
fn live_root_slots_share_generations_with_groups_and_fail_closed_on_modal_dispatch() {
    use super::super::group_scheduler::{GroupCallback, GroupScheduler};

    let mut commands = BattleCommands::new(battle());
    let action = commands.insert_command(0, 5, CommandKind::Attack).unwrap();
    let slot = commands.find(action).unwrap();
    assert_eq!((action, slot), (ActionId(1), 0));
    assert_eq!(commands.queue.slots[slot].generation, Some(3));
    commands.advance_to(0.).unwrap();
    commands.advance_to(0.).unwrap();
    assert_eq!(commands.queue.generation, 3);
    let mut groups = GroupScheduler::default();
    let group = groups.allocate(6, None, true, &mut commands).unwrap();
    assert_eq!(group.generation, 4);
    assert_eq!(
        groups.register(group, GroupCallback::Function(()), 0., 0., &mut commands),
        Some(0)
    );
    assert_eq!(commands.queue.generation, 5);
    commands.queue.set(slot, None);
    assert!(commands.queue.slots[slot].generation.is_none());
    let replacement = commands.insert_command(0, 5, CommandKind::Attack).unwrap();
    assert_eq!(commands.find(replacement).unwrap(), slot);
    assert_eq!((replacement, commands.queue.generation), (ActionId(2), 6));
    for _ in 1..246 {
        groups.allocate(6, None, true, &mut commands).unwrap();
    }
    let before = commands.queue.generation;
    let group = groups.allocate(6, None, true, &mut commands).unwrap();
    assert_eq!(commands.queue.slots[2].generation, Some(before + 1));
    assert_eq!(group.generation, before + 2);
    assert_eq!(commands.queue.free_slot(), Some(3));
    for _ in 247..256 {
        groups.allocate(6, None, true, &mut commands).unwrap();
    }
    let before = commands.queue.generation;
    let modal_slot = commands.queue.free_slot().unwrap();
    assert!(groups.allocate(6, None, true, &mut commands).is_none());
    assert_eq!(commands.queue.generation, before + 1);
    assert_eq!(
        commands.queue.slots[modal_slot].generation,
        Some(before + 1)
    );
    let rng = *commands.battle.rng();
    assert_eq!(
        commands.advance_to(0.),
        Err(CommandError::UnsupportedPresentation)
    );
    assert_eq!(*commands.battle.rng(), rng);
    assert_eq!(commands.find(replacement).unwrap(), 0);
}

#[test]
#[ignore = "requires PAL3_ROOT_FRAME_OWNER_ORACLE from local original root scans"]
fn original_root_scans_match_live_command_slot_and_shared_generation_ownership() {
    use super::super::group_scheduler::{GroupCallback, GroupScheduler};

    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_ROOT_FRAME_OWNER_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    for case in native["cases"].as_array().unwrap() {
        let mut commands = BattleCommands::new(battle());
        let a = commands.insert_command(0, 5, CommandKind::Attack).unwrap();
        let b = commands.insert_command(1, 5, CommandKind::Attack).unwrap();
        let mut c = None;
        let earlier_hole = case["earlier_hole"].as_bool().unwrap();
        let mut groups = GroupScheduler::default();
        for frame in case["frames"].as_array().unwrap() {
            let mut calls = vec![];
            for slot in 0..commands.queue.len() {
                if slot == commands.queue.player_manager_slot {
                    calls.push(serde_json::json!({
                        "name": "manager", "slot": slot,
                        "generation": commands.queue.slots[slot].generation.unwrap(),
                    }));
                    continue;
                }
                let Some(command) = commands.queue[slot] else {
                    continue;
                };
                let name = if command.id == a {
                    "a"
                } else if command.id == b {
                    "b"
                } else {
                    assert_eq!(Some(command.id), c);
                    "c"
                };
                calls.push(serde_json::json!({
                    "name": name, "slot": slot,
                    "generation": commands.queue.slots[slot].generation.unwrap(),
                }));
                if command.id == a && case["group_interleave"].as_bool().unwrap() {
                    let group = groups.allocate(6, None, true, &mut commands).unwrap();
                    assert_eq!(group.generation, 5);
                    assert_eq!(
                        groups.register(group, GroupCallback::Function(()), 0., 0., &mut commands,),
                        Some(0)
                    );
                }
                if (command.id == a && !earlier_hole) || (command.id == b && earlier_hole) {
                    c = Some(commands.insert_command(2, 5, CommandKind::Attack).unwrap());
                }
                commands.queue.set(slot, None);
            }
            assert_eq!(serde_json::Value::Array(calls), frame["calls"]);
            assert_eq!(
                commands.queue.generation as u64,
                frame["generation"].as_u64().unwrap()
            );
            assert_eq!(
                commands
                    .queue
                    .slots
                    .iter()
                    .filter(|slot| slot.generation.is_some())
                    .count() as u64,
                frame["root_count"].as_u64().unwrap()
            );
        }
    }
}

#[test]
fn combined_attack_rejection_is_atomic_and_rechecked_only_before_start() {
    use fileformats::pal3::gdb::CombinedActionDefinition;
    let data = crate::openpal3::loaders::stats::test_data_with_combined_actions(
        crate::openpal3::loaders::stats::test_data(),
        vec![CombinedActionDefinition {
            name: "Combo508".into(),
            id: 508,
            action: 0,
            roles: [101, 104, 106, 107],
            formations: [1, 2, 3, 4],
            weapons: [2, 6, 5, 3],
            conditions: [0, 26, 26, 26],
            target_mode: 3,
            amounts: [-1, 0, 0],
            damage_percent: 0,
        }],
    );
    let original = battle();
    let actors = std::array::from_fn(|slot| {
        if slot < 4 || slot == 5 {
            let mut actor = original.actor(0).unwrap().clone();
            if slot < 4 {
                actor.formation = slot as i32 + 1;
                actor.weapon_subtype = [2, 6, 5, 3][slot];
                actor.poison.active[0] = slot > 0;
            }
            Some(actor)
        } else {
            None
        }
    });
    let mut commands = BattleCommands::new(
        BattleState::new(actors, Opening::PartyReady, 1, 0).with_combined_actions(&data),
    );
    assert!(commands.set_selection_source(Some(0)));
    assert_eq!(commands.battle().unsupported_attack_redirect(0), Some(508));
    let id = commands.queue_attack(0, 5).unwrap();
    let events = commands.advance_to(0.).unwrap();
    assert_eq!(
        events,
        vec![CommandEvent::CombinedReady {
            id,
            source: 0,
            combined_id: 508,
        }]
    );
    let report = commands.resolve_combined_action_command(id, &data).unwrap();
    assert_eq!(report.combined_id, 508);
    assert_eq!(report.targets.len(), 1);
    assert_eq!(report.targets[0].target, 5);
    assert!(report.targets[0].hp_change < 0);
    assert!(!commands.source_busy(0));

    // Re-check when condition is toggled off before start: runs normal attack and does not redirect after start.
    let mut commands = BattleCommands::new(
        BattleState::new(
            std::array::from_fn(|slot| {
                if slot < 4 || slot == 5 {
                    let mut actor = original.actor(0).unwrap().clone();
                    if slot < 4 {
                        actor.formation = slot as i32 + 1;
                        actor.weapon_subtype = [2, 6, 5, 3][slot];
                        actor.poison.active[0] = slot > 0 && slot != 3;
                    }
                    Some(actor)
                } else {
                    None
                }
            }),
            Opening::PartyReady,
            1,
            0,
        )
        .with_combined_actions(&data),
    );
    assert!(commands.set_selection_source(Some(0)));
    let id = commands.queue_attack(0, 5).unwrap();
    let events = commands.advance_to(0.).unwrap();
    assert!(
        matches!(events.as_slice(), [CommandEvent::Started { id: started, .. }] if *started == id)
    );
    assert!(commands.battle.set_poison(3, 0, true).unwrap());
    commands.advance_to(0.1).unwrap();
    assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
}

fn caster() -> (
    BattleCommands,
    EnemyAiProfile,
    crate::openpal3::loaders::stats::StatsData,
) {
    use fileformats::pal3::gdb::{MagicDefinition, RoleDefinition};
    let profile = EnemyAiProfile {
        role_id: 706,
        spells: [207, 0, 0, 215],
        uses_items: false,
    };
    let mut spell = MagicDefinition {
        id: 207,
        kind: 2,
        target_mode: 3,
        mp_cost: 20,
        prerequisite: -1,
        ..Default::default()
    };
    spell.conditions[0] = 1;
    let instant = MagicDefinition {
        id: 215,
        ..spell.clone()
    };
    let data = crate::openpal3::loaders::stats::test_data_with_combat(
        &[RoleDefinition {
            id: 706,
            spells: profile.spells,
            spell_levels: [1, 0, 0, 0],
            ..Default::default()
        }],
        &[spell, instant],
    );
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(battle().actor(0).unwrap().clone());
    actors[5] = Some(battle().actor(5).unwrap().clone());
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::EnemiesReady, 1, 0));
    commands.set_running(true);
    (commands, profile, data)
}

fn idle_turns() -> TurnGates {
    TurnGates {
        actor_idle: [true; ACTOR_SLOTS],
        ui_open: false,
        external_mode_allows_turns: true,
    }
}

fn spell_timing() -> SpellTiming {
    SpellTiming {
        first_visual: 0.25,
        second_visual: 0.75,
        effect: 1.0,
    }
}

fn spell_signals() -> SpellAnimationSignals {
    SpellAnimationSignals {
        group_valid: true,
        actor_idle: true,
        aborted: false,
    }
}

fn party_caster(source: usize, spell: u32, rank: u8, speed: i32) -> BattleCommands {
    let baseline = battle();
    let mut actors = std::array::from_fn(|_| None);
    actors[source] = baseline.actor(0).cloned();
    actors[source].as_mut().unwrap().attributes.speed = speed;
    actors[5] = baseline.actor(5).cloned();
    let mut magic = serde_json::to_value(MagicState::default()).unwrap();
    magic["learned"][source][spell.to_string()] = serde_json::json!({ "level": rank, "uses": 0 });
    BattleCommands::new(
        BattleState::new(actors, Opening::PartyReady, 6, 200)
            .with_party_magic(serde_json::from_value(magic).unwrap()),
    )
}

fn party_spell_data() -> crate::openpal3::loaders::stats::StatsData {
    use fileformats::pal3::gdb::MagicDefinition;
    let mut spell = MagicDefinition {
        id: 301,
        kind: 2,
        target_mode: 3,
        prerequisite: -1,
        mp_cost: 20,
        elements: [false, false, true, false, false],
        usable_by: [true; 5],
        ..Default::default()
    };
    spell.resource_amounts[0] = -25;
    crate::openpal3::loaders::stats::test_data_with_magic(&[spell])
}

#[test]
fn melee_group_completion_keeps_its_root_and_hold_until_the_manager_relative_poll() {
    for (root_slot, marked) in [(0, false), (0, true), (2, false), (2, true)] {
        let mut commands = BattleCommands::new(battle());
        let id = if marked {
            commands
                .queue_attack_with_markers(0, 5, AttackMarkers::NATIVE)
                .unwrap()
        } else {
            commands.queue_attack(0, 5).unwrap()
        };
        assert_eq!(
            commands.finish_melee_group(id),
            Err(CommandError::NotStarted)
        );
        commands.set_command_slot_for_test(id, root_slot);
        commands.advance_to(0.).unwrap();
        let rng = *commands.battle.rng();
        let generation = commands.queue.generation;
        commands.finish_melee_group(id).unwrap();
        if marked {
            assert_eq!(
                commands.hit_frame(id, AttackMarkers::NATIVE.primary),
                Err(CommandError::PresentationAlreadyCompleted)
            );
        } else {
            assert_eq!(
                commands.hit(id),
                Err(CommandError::PresentationAlreadyCompleted)
            );
        }
        assert_eq!(
            commands.finish_melee_group(id),
            Err(CommandError::PresentationAlreadyCompleted)
        );
        assert!(commands.command_targets(id).is_ok());
        assert!(commands.battle.timeline().meter(0).unwrap().held());
        commands.advance_before_player_manager(0.).unwrap();
        assert_eq!(commands.command_targets(id).is_ok(), root_slot == 2);
        assert_eq!(
            commands.battle.timeline().meter(0).unwrap().held(),
            root_slot == 2
        );
        commands.advance_after_player_manager(0.).unwrap();
        assert!(commands.command_targets(id).is_err());
        assert!(!commands.battle.timeline().meter(0).unwrap().held());
        assert_eq!(commands.queue.generation, generation);
        assert_eq!(*commands.battle.rng(), rng);
    }
}

#[test]
fn casting_group_completion_waits_for_its_root_poll_without_releasing_early() {
    let data = party_spell_data();
    for root_slot in [0, 2] {
        let mut commands = party_caster(0, 301, 3, 20);
        let id = commands
            .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
            .unwrap();
        assert_eq!(
            commands.finish_spell_group(id),
            Err(CommandError::NotStarted)
        );
        commands.advance_to(0.).unwrap();
        commands
            .start_spell_presentation(id, spell_timing())
            .unwrap();
        commands.set_command_slot_for_test(id, root_slot);
        let generation = commands.queue.generation;
        let rng = *commands.battle.rng();
        commands.finish_spell_group(id).unwrap();
        assert_eq!(commands.queue.generation, generation);
        assert!(commands.battle.timeline().meter(0).unwrap().held());
        assert!(commands.spell_action(id).is_ok());
        assert_eq!(
            commands.finish_spell_group(id),
            Err(CommandError::PresentationAlreadyCompleted)
        );
        assert!(
            commands
                .advance_before_player_manager(0.)
                .unwrap()
                .is_empty()
        );
        assert_eq!(commands.spell_action(id).is_ok(), root_slot == 2);
        assert_eq!(
            commands.battle.timeline().meter(0).unwrap().held(),
            root_slot == 2
        );
        assert!(
            commands
                .advance_after_player_manager(0.)
                .unwrap()
                .is_empty()
        );
        assert!(commands.spell_action(id).is_err());
        assert!(!commands.battle.timeline().meter(0).unwrap().held());
        assert_eq!(*commands.battle.rng(), rng);
        assert_eq!(commands.battle.actor(0).unwrap().vitals.current.mp, 100);
        assert_eq!(commands.queue.generation, generation);
    }
}

#[test]
#[ignore = "requires PAL3_CASTING_ROOT_COMPLETION_ORACLE from local original composed root/group scans"]
fn original_casting_root_poll_matches_group_completion_and_actor_release_phases() {
    use super::super::{
        actor_tasks::ActorTaskQueue,
        group_scheduler::{GroupCallback, GroupScheduler},
    };
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_CASTING_ROOT_COMPLETION_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    for case in native["cases"].as_array().unwrap() {
        let source = case["source"].as_u64().unwrap() as usize;
        let (mut commands, id) = if source < 5 {
            let data = party_spell_data();
            let mut commands = party_caster(source, 301, 3, 20);
            let id = commands
                .queue_player_spell(source, 301, SpellTargets::Single(5), &data)
                .unwrap();
            (commands, id)
        } else {
            let (mut commands, profile, data) = caster();
            if source != 5 {
                let mut actors = std::array::from_fn(|slot| commands.battle.actor(slot).cloned());
                actors[source] = actors[5].take();
                commands =
                    BattleCommands::new(BattleState::new(actors, Opening::EnemiesReady, 1, 0));
                commands.set_running(true);
            }
            let id = commands
                .queue_enemy_spell(source, &profile, 207, SpellTargets::Single(0), &data)
                .unwrap();
            (commands, id)
        };
        commands.advance_to(0.).unwrap();
        if source >= 5 {
            commands
                .battle
                .timeline_mut()
                .set_progress(source, 0, READY_THRESHOLD, true);
            commands.advance_to(0.).unwrap();
        }
        commands
            .start_spell_presentation(id, spell_timing())
            .unwrap();
        commands.set_command_slot_for_test(id, case["command_slot"].as_u64().unwrap() as usize);
        let mut groups = GroupScheduler::default();
        let group = groups.allocate(14, None, false, &mut commands).unwrap();
        for callback in 0..7 {
            let kind = if callback == 6 {
                GroupCallback::ActorReturn(callback)
            } else {
                GroupCallback::Function(callback)
            };
            groups
                .register(group, kind, -1., 0., &mut commands)
                .unwrap();
        }
        assert!(groups.start(group, 0.));
        let mut tasks = ActorTaskQueue::<()>::default();
        let mut allocated = true;
        let mut published = false;
        let rng = *commands.battle.rng();
        let snapshot = |commands: &BattleCommands,
                        groups: &GroupScheduler<usize>,
                        tasks: &ActorTaskQueue<()>,
                        allocated| {
            serde_json::json!({
                "command_active": commands.spell_action(id).is_ok(),
                "held": commands.battle.timeline().meter(source).unwrap().held(),
                "group_allocated": allocated,
                "group_state": if groups.result(group).is_some() { 4 } else { 3 },
                "actor_owned": tasks.owner().is_some(),
                "actor_owner": tasks.owner().map_or(0, |(owner, _)| owner),
                "actor_tasks": tasks.tasks().len(),
            })
        };
        for (frame, expected) in case["frames"].as_array().unwrap().iter().enumerate() {
            let now = frame as f32 * 0.125;
            commands.advance_before_player_manager(now).unwrap();
            if allocated && commands.spell_action(id).is_err() {
                assert!(groups.retire(group));
                allocated = false;
            }
            let manager = snapshot(&commands, &groups, &tasks, allocated);
            for key in ["command_active", "held"] {
                assert_eq!(
                    manager[key], expected["manager"][key],
                    "{source}/{frame}/{key}"
                );
            }
            commands.advance_after_player_manager(now).unwrap();
            if allocated && commands.spell_action(id).is_err() {
                assert!(groups.retire(group));
                allocated = false;
            }
            assert_eq!(
                snapshot(&commands, &groups, &tasks, allocated),
                expected["root"]
            );
            groups.scan(now, |groups, call| {
                match call.kind.payload() {
                    0 => assert!(tasks.acquire_group(u64::from(group.generation))),
                    6 => tasks.release(u64::from(group.generation)).unwrap(),
                    _ => {}
                }
                assert!(groups.finish(call, 0));
            });
            if !published && groups.result(group).is_some() {
                commands.finish_spell_group(id).unwrap();
                published = true;
            }
            assert_eq!(
                snapshot(&commands, &groups, &tasks, allocated),
                expected["groups"]
            );
        }
        assert_eq!(*commands.battle.rng(), rng);
        assert_eq!(
            commands.battle.actor(source).unwrap().vitals.current.mp,
            100
        );
    }
}

#[test]
fn combined_spell_rejection_precedes_preparation_and_does_not_redirect_started_casts() {
    use fileformats::pal3::gdb::CombinedActionDefinition;
    let data = crate::openpal3::loaders::stats::test_data_with_combined_actions(
        party_spell_data(),
        vec![CombinedActionDefinition {
            name: "Combo501".into(),
            id: 501,
            action: 301,
            roles: [101, 102, 0, 0],
            formations: [0; 4],
            weapons: [0; 4],
            conditions: [-1, 26, -1, -1],
            target_mode: 2,
            amounts: [-1, 0, 0],
            damage_percent: 0,
        }],
    );
    for rank in [0, 3] {
        let baseline = party_caster(0, 301, rank, 20);
        let mut actors = std::array::from_fn(|slot| baseline.battle().actor(slot).cloned());
        actors[4] = actors[0].clone();
        actors[4].as_mut().unwrap().poison.active[0] = true;
        let mut commands = BattleCommands::new(
            BattleState::new(actors.clone(), Opening::PartyReady, 6, 200)
                .with_party_magic(baseline.battle().party_magic().unwrap().clone())
                .with_combined_actions(&data),
        );
        commands.set_running(true);
        assert!(commands.set_selection_source(Some(0)));
        let id = commands
            .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
            .unwrap();
        let events = commands.advance_to(0.).unwrap();
        assert_eq!(
            events,
            vec![CommandEvent::CombinedReady {
                id,
                source: 0,
                combined_id: 501,
            }]
        );
        let report = commands.resolve_combined_action_command(id, &data).unwrap();
        assert_eq!(report.combined_id, 501);
        assert_eq!(report.targets.len(), 1);
        assert!(report.targets[0].hp_change < 0);
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);

        // Already-started cast is not redirected if partner meets condition mid-preparation.
        let mut commands = BattleCommands::new(
            BattleState::new(actors, Opening::PartyReady, 6, 200)
                .with_party_magic(baseline.battle().party_magic().unwrap().clone())
                .with_combined_actions(&data),
        );
        commands.set_running(true);
        assert!(commands.set_selection_source(Some(0)));
        assert!(commands.battle.set_poison(4, 0, false).unwrap());
        let id = commands
            .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
            .unwrap();
        assert!(
            commands
                .advance_to(0.)
                .unwrap()
                .iter()
                .any(|event| matches!(
                    event, CommandEvent::SpellPreparing { id: started, .. } if *started == id
                ))
        );
        assert!(commands.battle.set_poison(4, 0, true).unwrap());
        commands.advance_to(0.016).unwrap();
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
    }
}

#[test]
fn fatal_selector_releases_the_meter_without_releasing_its_ui_index_or_pause() {
    for source in 0..5 {
        let baseline = battle();
        let mut actors = std::array::from_fn(|_| None);
        actors[source] = baseline.actor(0).cloned();
        actors[5] = baseline.actor(5).cloned();
        let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
        assert!(commands.set_selection_source(Some(source)));
        commands.set_paused(true);
        commands.battle.timeline_mut().hold_actor(5, true);
        commands.battle.mutate_hp_for_test(source, -10000);
        assert!(commands.take_deaths()[source]);
        assert!(commands.battle.timeline().meter(source).unwrap().held());
        for _ in 0..2 {
            assert!(commands.set_selection_source(Some(source)));
            assert_eq!(commands.selection_source, Some(source));
            assert!(!commands.battle.timeline().meter(source).unwrap().held());
            assert!(commands.battle.timeline().meter(5).unwrap().held());
            assert!(commands.battle.timeline().paused());
            assert!(commands.queue_attack(source, 5).is_err());
        }
        assert!(commands.set_selection_source(None));
        assert!(!commands.set_selection_source(Some(source)));
    }
}

#[test]
fn selector_hold_keeps_its_source_admissible_and_transfers_only_to_its_action() {
    for source in 0..5 {
        let baseline = battle();
        let mut actors = std::array::from_fn(|_| None);
        actors[source] = baseline.actor(0).cloned();
        actors[5] = baseline.actor(5).cloned();
        let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
        commands
            .battle
            .timeline_mut()
            .set_progress(5, READY_THRESHOLD, 0, false);
        commands.battle.timeline_mut().hold_actor(5, true);
        commands.battle.timeline_mut().hold_actor(source, true);
        assert!(!commands.set_selection_source(Some(source)));
        assert!(commands.battle.timeline().meter(source).unwrap().held());
        commands.battle.timeline_mut().hold_actor(source, false);
        assert!(commands.set_selection_source(Some(source)));
        assert!(commands.battle.timeline().meter(source).unwrap().held());
        assert_eq!(commands.ready_actors().collect::<Vec<_>>(), vec![source]);
        assert!(!commands.set_selection_source(Some(5)));
        assert!(!commands.set_selection_source(Some((source + 1) % 5)));
        assert_eq!(
            commands.queue_attack(5, source),
            Err(CommandError::NotReady)
        );
        assert!(commands.queue_attack(source, 10).is_err());
        assert!(commands.battle.timeline().meter(source).unwrap().held());

        assert!(commands.set_selection_source(None));
        assert!(!commands.battle.timeline().meter(source).unwrap().held());
        assert!(commands.battle.timeline().meter(5).unwrap().held());
        assert!(commands.set_selection_source(Some(source)));
        let id = commands.queue_attack(source, 5).unwrap();
        assert!(!commands.ready_actors().any(|slot| slot == source));
        assert!(commands.set_selection_source(None));
        assert!(commands.battle.timeline().meter(source).unwrap().held());
        commands.cancel(id).unwrap();
        assert!(!commands.battle.timeline().meter(source).unwrap().held());
        assert!(commands.ready_actors().any(|slot| slot == source));

        assert!(commands.set_selection_source(Some(source)));
        let id = commands.queue_attack(source, 5).unwrap();
        assert!(commands.set_selection_source(None));
        assert!(commands.advance_to(0.).unwrap().iter().any(
            |event| matches!(event, CommandEvent::Started { id: started, .. } if *started == id)
        ));
        assert!(commands.battle.timeline().meter(source).unwrap().held());
        commands.complete(id).unwrap();
        assert!(!commands.battle.timeline().meter(source).unwrap().held());
        assert!(commands.battle.timeline().meter(5).unwrap().held());
        assert!(!commands.set_selection_source(Some(source)));
        assert!(!commands.ready_actors().any(|slot| slot == source));
    }
}

#[test]
fn selector_hold_handoff_releases_for_casting_defend_and_pending_failure() {
    let data = party_spell_data();
    for spell in [false, true] {
        let mut commands = party_caster(0, 301, 2, 3);
        assert!(commands.set_selection_source(Some(0)));
        let id = if spell {
            commands.queue_player_spell(0, 301, SpellTargets::Single(5), &data)
        } else {
            commands.queue_defend(0)
        }
        .unwrap();
        assert!(commands.set_selection_source(None));
        assert!(commands.battle.timeline().meter(0).unwrap().held());
        let events = commands.advance_to(0.).unwrap();
        assert!(events.iter().any(|event| if spell {
            matches!(event, CommandEvent::SpellPreparing { id: started, .. } if *started == id)
        } else {
            matches!(event, CommandEvent::DefendStarted { id: started, .. } if *started == id)
        }));
        assert!(!commands.battle.timeline().meter(0).unwrap().held());
        commands.cancel(id).unwrap();
    }
    let mut commands = party_caster(0, 301, 2, 3);
    assert!(commands.set_selection_source(Some(0)));
    let id = commands
        .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
        .unwrap();
    commands.cancel(id).unwrap();
    assert!(commands.battle.timeline().meter(0).unwrap().held());
    let id = commands
        .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
        .unwrap();
    assert!(commands.set_selection_source(None));
    commands.battle.timeline_mut().reset_progress(0);
    assert_eq!(
        commands.advance_to(0.).unwrap(),
        vec![CommandEvent::SpellCancelled {
            id,
            reason: SpellCancelReason::Interrupted,
        }]
    );
    assert!(!commands.battle.timeline().meter(0).unwrap().held());

    let mut commands = BattleCommands::new(battle());
    assert!(commands.set_selection_source(Some(0)));
    let id = commands.queue_attack(0, 5).unwrap();
    assert!(commands.set_selection_source(None));
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = commands.battle.actor(0).cloned();
    commands.battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
    commands.battle.timeline_mut().hold_actor(0, true);
    assert!(commands.advance_to(0.).unwrap().iter().any(
        |event| matches!(event, CommandEvent::Cancelled { id: cancelled, .. } if *cancelled == id)
    ));
    assert!(!commands.battle.timeline().meter(0).unwrap().held());
}

#[test]
fn owned_party_command_uses_authored_casting_and_credits_only_one_timed_effect() {
    use fileformats::pal3::effect_link::EffectLinks;
    let data = party_spell_data();
    let mut commands = party_caster(0, 301, 3, 3);
    let id = commands
        .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
        .unwrap();
    assert_eq!(
        commands.queue_player_spell(0, 301, SpellTargets::Single(5), &data),
        Err(CommandError::Busy)
    );
    assert!(
        commands.advance_to(0.0).unwrap().iter().any(
            |event| matches!(event, CommandEvent::SpellReady { id: ready, .. } if *ready == id)
        )
    );
    let mut bytes = vec![0; 384 * 60];
    bytes[..4].copy_from_slice(&301u32.to_le_bytes());
    bytes[4..8].copy_from_slice(&(-1i32).to_le_bytes());
    bytes[32..36].copy_from_slice(&(-1i32).to_le_bytes());
    for (offset, time) in [(24, 0.25f32), (52, 0.75), (28, 1.0)] {
        bytes[offset..offset + 4].copy_from_slice(&time.to_le_bytes());
    }
    let plan = commands
        .start_authored_spell_presentation(id, &EffectLinks::read(&bytes).unwrap(), &data)
        .unwrap();
    assert_eq!(plan.animation, "z06");
    let signals = spell_signals();
    for time in [0.0, 0.25, 0.75] {
        let report = commands
            .advance_spell_presentation(id, time, signals, [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert!(report.effect.is_none());
        assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
        assert_eq!(
            commands
                .battle()
                .party_magic()
                .unwrap()
                .progress(0, 301)
                .unwrap()
                .uses,
            0
        );
    }
    let mut animating = signals;
    animating.actor_idle = false;
    let hit = commands
        .advance_spell_presentation(id, 1.0, animating, [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert!(!hit.presentation.ended);
    assert_eq!(hit.effect.unwrap().mp_change, -20);
    assert!(commands.battle().actor(5).unwrap().vitals.current.hp < 10000);
    let after = *commands.battle().rng();
    let finish = commands
        .advance_spell_presentation(id, 1.1, signals, [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert!(finish.presentation.ended);
    assert!(finish.effect.is_none());
    commands.complete(id).unwrap();
    assert_eq!(*commands.battle().rng(), after);
    assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 80);
    let progress = commands
        .battle()
        .party_magic()
        .unwrap()
        .progress(0, 301)
        .unwrap();
    assert_eq!((progress.level, progress.uses), (3, 1));
}

#[test]
fn interrupted_party_preparation_never_pays_or_credits_and_can_be_reselected() {
    let data = party_spell_data();
    let mut commands = party_caster(0, 301, 0, 3);
    assert_eq!(
        commands.queue_player_spell(0, 302, SpellTargets::Single(5), &data),
        Err(CommandError::Spell(SpellError::NotOwned))
    );
    assert_eq!(commands.next_id, 0);
    let id = commands
        .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
        .unwrap();
    let before = *commands.battle().rng();
    commands.advance_to(0.0).unwrap();
    assert_eq!(
        commands.start_spell_presentation(id, spell_timing()),
        Err(CommandError::NotStarted)
    );
    commands
        .battle
        .timeline_mut()
        .set_progress(0, 5750, 0, false);
    assert_eq!(
        commands.advance_to(0.0).unwrap(),
        [CommandEvent::SpellCancelled {
            id,
            reason: SpellCancelReason::Interrupted
        }]
    );
    assert_eq!(commands.battle().actor(0).unwrap().vitals.current.mp, 100);
    assert_eq!(
        commands
            .battle()
            .party_magic()
            .unwrap()
            .progress(0, 301)
            .unwrap()
            .uses,
        0
    );
    assert_eq!(*commands.battle().rng(), before);
    assert_eq!(
        commands.queue_player_spell(0, 301, SpellTargets::Single(5), &data),
        Err(CommandError::NotReady)
    );
    commands
        .battle
        .timeline_mut()
        .set_progress(0, READY_THRESHOLD, 0, false);
    assert!(
        commands
            .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
            .is_ok()
    );
}

#[test]
#[ignore = "requires original assets and PAL3_PARTY_CASTING_ORACLE"]
fn original_party_preparation_and_timed_dispatch_match_owned_commands() {
    use common::store_ext::StoreExt2;
    let vfs = packfs::init_virtual_fs(std::env::var("PAL3_ASSET_PATH").unwrap(), None);
    let data = crate::openpal3::loaders::stats::StatsData::load(
        &vfs.read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
            .unwrap(),
        &vfs.read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
            .unwrap(),
    )
    .unwrap();
    let oracle: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_PARTY_CASTING_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let preparation = oracle["preparation"].as_array().unwrap();
    let effects = oracle["effects"].as_array().unwrap();
    assert!(!preparation.is_empty() && !effects.is_empty());
    let targets = |spell| {
        if data.magic(spell).unwrap().target_mode == 3 {
            SpellTargets::Single(5)
        } else {
            let mut mask = [false; ACTOR_SLOTS];
            mask[5] = true;
            SpellTargets::Group(mask)
        }
    };
    for case in preparation {
        let source = case["source"].as_u64().unwrap() as usize;
        let spell = case["spell_id"].as_u64().unwrap() as u32;
        let mut commands = party_caster(
            source,
            spell,
            case["rank"].as_u64().unwrap() as u8,
            case["speed"].as_i64().unwrap() as i32,
        );
        commands.battle.timeline_mut().begin_action(source, 35);
        commands.battle.timeline_mut().set_progress(
            source,
            READY_THRESHOLD,
            case["action"].as_i64().unwrap() as i32,
            false,
        );
        let id = commands
            .queue_player_spell(source, spell, targets(spell), &data)
            .unwrap_or_else(|error| panic!("party preparation {case}: {error:?}"));
        commands.advance_to(0.0).unwrap();
        let meter = commands.battle().timeline().meter(source).unwrap();
        assert_eq!(
            [
                meter.ready,
                meter.action,
                i32::from(meter.action_rate),
                i32::from(meter.preparing)
            ],
            ["ready", "action", "rate", "preparing"].map(|name| if name == "preparing" {
                i32::from(case["started"][name].as_bool().unwrap())
            } else {
                case["started"][name].as_i64().unwrap() as i32
            }),
            "party preparation start {case}"
        );
        let slot = commands.find(id).unwrap();
        if commands.queue[slot].unwrap().spell.unwrap().phase == SpellPhase::Preparing {
            match case["phase"].as_str().unwrap() {
                "ready" => {
                    commands
                        .battle
                        .timeline_mut()
                        .set_progress(source, 0, READY_THRESHOLD, true);
                }
                "interrupted" => {
                    commands
                        .battle
                        .timeline_mut()
                        .set_progress(source, 5750, 0, false);
                }
                "defeated" => {
                    let meter = *commands.battle().timeline().meter(source).unwrap();
                    let mut actors =
                        std::array::from_fn(|slot| commands.battle().actor(slot).cloned());
                    actors[source].as_mut().unwrap().vitals.enabled = false;
                    commands.battle = BattleState::new(actors, Opening::PartyReady, 6, 200)
                        .with_party_magic(commands.battle().party_magic().unwrap().clone());
                    commands
                        .battle
                        .timeline_mut()
                        .begin_action(source, meter.action_rate);
                    commands.battle.timeline_mut().set_progress(
                        source,
                        meter.ready,
                        meter.action,
                        meter.preparing,
                    );
                }
                _ => {}
            }
            let mut silenced = [false; ACTOR_SLOTS];
            silenced[source] = case["phase"] == "silenced";
            commands
                .advance_to_with_casting_signals(0.0, [0; ACTOR_SLOTS], silenced)
                .unwrap();
        }
        let meter = commands.battle().timeline().meter(source).unwrap();
        assert_eq!(
            (
                meter.ready,
                meter.action,
                meter.action_rate,
                meter.preparing,
                meter.held()
            ),
            (
                case["result"]["ready"].as_i64().unwrap() as i32,
                case["result"]["action"].as_i64().unwrap() as i32,
                case["result"]["rate"].as_u64().unwrap() as u8,
                case["result"]["preparing"].as_bool().unwrap(),
                case["result"]["held"].as_bool().unwrap()
            ),
            "party preparation result {case}"
        );
        assert_eq!(
            commands.find(id).ok().is_some_and(|slot| {
                commands.queue[slot].unwrap().spell.unwrap().phase == SpellPhase::Preparing
            }),
            case["active"].as_bool().unwrap(),
            "{case}"
        );
        assert_eq!(
            commands
                .battle()
                .party_magic()
                .unwrap()
                .progress(source as i32, spell)
                .unwrap()
                .uses,
            0
        );
    }
    for case in effects {
        let source = case["source"].as_u64().unwrap() as usize;
        let spell = case["spell_id"].as_u64().unwrap() as u32;
        let mut commands = party_caster(source, spell, 3, 3);
        let id = commands
            .queue_player_spell(source, spell, targets(spell), &data)
            .unwrap();
        commands.advance_to(0.0).unwrap();
        commands
            .start_spell_presentation(id, spell_timing())
            .unwrap();
        let mut actors = std::array::from_fn(|slot| commands.battle().actor(slot).cloned());
        actors[source].as_mut().unwrap().vitals.enabled = case["enabled"].as_bool().unwrap();
        if case["affordable"] == false {
            actors[source].as_mut().unwrap().vitals.current.mp = 0;
        }
        commands.battle = BattleState::new(actors, Opening::PartyReady, 6, 200)
            .with_party_magic(commands.battle().party_magic().unwrap().clone());
        let report = commands
            .advance_spell_presentation(
                id,
                case["elapsed"].as_f64().unwrap() as f32,
                SpellAnimationSignals {
                    group_valid: case["valid_group"].as_bool().unwrap(),
                    actor_idle: case["idle"].as_bool().unwrap(),
                    aborted: case["aborted"].as_bool().unwrap(),
                },
                [true; ACTOR_SLOTS],
                &data,
            )
            .unwrap();
        assert_eq!(report.effect.is_some(), case["dispatches"] == 1, "{case}");
        assert_eq!(
            report.presentation.ended,
            case["ended"].as_bool().unwrap(),
            "{case}"
        );
        let visuals: Vec<_> = [
            report.presentation.first_visual,
            report.presentation.second_visual,
        ]
        .into_iter()
        .enumerate()
        .filter_map(|(i, value)| value.then_some(i + 1))
        .collect();
        assert_eq!(serde_json::json!(visuals), case["visuals"], "{case}");
        assert_eq!(
            commands
                .battle()
                .party_magic()
                .unwrap()
                .progress(source as i32, spell)
                .unwrap()
                .uses,
            u8::from(report.effect.is_some()),
            "{case}"
        );
    }
    eprintln!(
        "Compared {} native owned party preparations and {} timed callbacks",
        preparation.len(),
        effects.len()
    );
}

#[test]
fn authored_presentation_rejects_missing_or_invalid_timing_before_holding_caster() {
    use fileformats::pal3::effect_link::EffectLinks;
    let (mut commands, profile, data) = caster();
    let id = commands
        .queue_enemy_spell(5, &profile, 215, SpellTargets::Single(0), &data)
        .unwrap();
    commands.advance_to(0.0).unwrap();
    let mut bytes = vec![0; 384 * 60];
    let empty = EffectLinks::read(&bytes).unwrap();
    assert_eq!(
        commands.start_authored_spell_presentation(id, &empty, &data),
        Err(CommandError::UnknownEffectLink)
    );
    bytes[..4].copy_from_slice(&215u32.to_le_bytes());
    bytes[4..8].copy_from_slice(&379i32.to_le_bytes());
    bytes[28..32].copy_from_slice(&f32::NAN.to_le_bytes());
    bytes[32..36].copy_from_slice(&(-1i32).to_le_bytes());
    let invalid = EffectLinks::read(&bytes).unwrap();
    assert_eq!(
        commands.start_authored_spell_presentation(id, &invalid, &data),
        Err(CommandError::InvalidSpellTiming)
    );
    assert!(!commands.battle().timeline().meter(5).unwrap().held());
    assert_eq!(
        commands.battle().timeline().meter(5).unwrap().action,
        READY_THRESHOLD
    );
    bytes[28..32].copy_from_slice(&2.0f32.to_le_bytes());
    let links = EffectLinks::read(&bytes).unwrap();
    let plan = commands
        .start_authored_spell_presentation(id, &links, &data)
        .unwrap();
    assert_eq!(plan.animation, "x1");
    assert_eq!(plan.stages[0].unwrap().effect_id, 379);
    assert!(plan.stages[1].is_none());
    assert!(commands.battle().timeline().meter(5).unwrap().held());
}

#[test]
#[ignore = "requires original assets and PAL3_EFFECT_LINK_ORACLE"]
fn original_authored_effect_links_and_casting_assets_match() {
    use crate::openpal3::loaders::stats::StatsData;
    use common::store_ext::StoreExt2;
    use fileformats::pal3::effect_link::EffectLinks;
    let vfs = packfs::init_virtual_fs(
        std::env::var("PAL3_ASSET_PATH").expect("PAL3_ASSET_PATH"),
        None,
    );
    let bytes = vfs
        .read_to_end("/basedata/basedata/cbdata/efflinker.dat")
        .unwrap();
    let links = EffectLinks::read(&bytes).unwrap();
    let database = vfs
        .read_to_end("/basedata/basedata/cbdata/PAL3_Softstar.gdb")
        .unwrap();
    let combat = vfs
        .read_to_end_from_gbk("/basedata/basedata/datascript/combat.ini")
        .unwrap();
    let data = StatsData::load(&database, &combat).unwrap();
    let fixtures: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_EFFECT_LINK_ORACLE").expect("PAL3_EFFECT_LINK_ORACLE"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        links.iter().count(),
        fixtures["records"].as_array().unwrap().len()
    );
    for expected in fixtures["records"].as_array().unwrap() {
        let link = links
            .get(expected["action_id"].as_u64().unwrap() as u32)
            .unwrap();
        assert_eq!(
            link.effect_time.to_bits(),
            (expected["effect"].as_f64().unwrap() as f32).to_bits()
        );
        for (index, stage) in link.stages.iter().enumerate() {
            let expected = &expected["stages"][index];
            assert_eq!(
                stage.effect_id,
                expected["effect_id"].as_i64().unwrap() as i32
            );
            assert_eq!(
                stage.start_time.to_bits(),
                (expected["start"].as_f64().unwrap() as f32).to_bits()
            );
            for axis in 0..3 {
                assert_eq!(
                    stage.position[axis].to_bits(),
                    (expected["position"][axis].as_f64().unwrap() as f32).to_bits()
                );
            }
            for flag in 0..4 {
                assert_eq!(
                    u64::from(stage.position_flags[flag]),
                    expected["flags"][flag].as_u64().unwrap()
                );
            }
        }
    }
    for case in fixtures["callbacks"].as_array().unwrap() {
        let id = case["spell_id"].as_u64().unwrap() as u32;
        let link = links.get(id).unwrap();
        let mut presentation = SpellPresentation::new(SpellTiming {
            first_visual: link.stages[0].start_time,
            second_visual: link.stages[1].start_time,
            effect: link.effect_time,
        });
        let step = presentation
            .advance(
                case["elapsed"].as_f64().unwrap() as f32,
                SpellPresentationSignals {
                    group_valid: case["group_valid"].as_bool().unwrap(),
                    actor_idle: case["idle"].as_bool().unwrap(),
                    actor_enabled: true,
                    affordable: true,
                    aborted: false,
                },
            )
            .unwrap();
        assert_eq!(
            u64::from(step.apply_effect),
            case["dispatches"].as_u64().unwrap(),
            "{case}"
        );
        assert_eq!(step.ended, case["ended"].as_bool().unwrap(), "{case}");
        let shown: Vec<_> = [step.first_visual, step.second_visual]
            .into_iter()
            .enumerate()
            .filter_map(|(index, shown)| shown.then_some(index as u64 + 1))
            .collect();
        let expected: Vec<_> = case["visuals"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        assert_eq!(shown, expected, "{case}");
        if let Some(parameter) = case["parameter"].as_f64() {
            let expected = fixtures["motions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|motion| {
                    motion["slot"] == 5 && motion["parameter"].as_f64() == Some(parameter)
                })
                .unwrap();
            assert_eq!(
                enemy_cast_animation(&data, 706, id).unwrap(),
                expected["name"].as_str().unwrap(),
                "{case}"
            );
        }
    }
    let profile = EnemyAiProfile::from_role(data.combat_role(706).unwrap());
    for spell_id in [207, 215] {
        let (mut commands, _, _) = caster();
        let id = commands
            .queue_enemy_spell(5, &profile, spell_id, SpellTargets::Single(0), &data)
            .unwrap();
        commands.advance_to(0.0).unwrap();
        commands.advance_to(4.0).unwrap();
        commands.advance_to(4.0).unwrap();
        let plan = commands
            .start_authored_spell_presentation(id, &links, &data)
            .unwrap();
        let motion = vfs
            .read_to_end(format!(
                "/basedata/basedata/ROLE/B06/{}.mv3",
                plan.animation
            ))
            .unwrap();
        let model = fileformats::mv3::read_mv3(&mut std::io::Cursor::new(motion)).unwrap();
        assert!(model.duration > 0);
        assert!(
            model
                .models
                .iter()
                .any(|model| model.frame_count > 0 && model.vertex_per_frame > 0)
        );
        let first = commands
            .advance_spell_presentation(id, 0.0, spell_signals(), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert!(first.presentation.start_animation && first.presentation.first_visual);
        assert!(first.effect.is_none());
        assert!(
            commands
                .advance_spell_presentation(id, 1.99, spell_signals(), [true; ACTOR_SLOTS], &data)
                .unwrap()
                .effect
                .is_none()
        );
        let effect = commands
            .advance_spell_presentation(id, 2.0, spell_signals(), [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert_eq!(effect.effect.unwrap().mp_change, -20);
        assert!(
            commands
                .battle()
                .actor(0)
                .unwrap()
                .poison
                .active
                .contains(&true)
        );
    }
}

#[test]
fn casting_prepares_then_applies_poison_and_costs_only_at_effect_time() {
    let (mut commands, profile, data) = caster();
    let id = commands
        .queue_enemy_spell(5, &profile, 207, SpellTargets::Single(0), &data)
        .unwrap();
    assert_eq!(
        commands.advance_to(0.0).unwrap(),
        vec![CommandEvent::SpellPreparing {
            id,
            source: 5,
            spell_id: 207
        }]
    );
    assert_eq!(
        commands.battle().timeline().meter(5).unwrap().action_rate,
        70
    );
    assert!(!commands.battle().timeline().meter(5).unwrap().held());
    commands.advance_to(4.0).unwrap();
    assert_eq!(commands.battle().actor(5).unwrap().vitals.current.mp, 100);
    assert_eq!(
        commands.advance_to(4.0).unwrap(),
        vec![CommandEvent::SpellReady {
            id,
            source: 5,
            spell_id: 207
        }]
    );
    commands
        .start_spell_presentation(id, spell_timing())
        .unwrap();
    assert!(commands.battle().timeline().meter(5).unwrap().held());
    let first = commands
        .advance_spell_presentation(id, 0.0, spell_signals(), [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert!(first.presentation.start_animation && first.effect.is_none());
    let visual = commands
        .advance_spell_presentation(id, 0.5, spell_signals(), [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert!(visual.presentation.first_visual && !visual.presentation.ended);
    assert_eq!(commands.battle().actor(5).unwrap().vitals.current.mp, 100);
    let effect = commands
        .advance_spell_presentation(id, 1.0, spell_signals(), [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert!(effect.presentation.ended);
    assert_eq!(effect.effect.unwrap().mp_change, -20);
    assert!(commands.battle().actor(0).unwrap().poison.active[0]);
    assert_eq!(commands.battle().actor(0).unwrap().vitals.current.hp, 10000);
    commands.complete(id).unwrap();
    assert!(!commands.battle().timeline().meter(5).unwrap().held());
    assert_eq!(
        commands.advance_spell_presentation(id, 2.0, spell_signals(), [true; ACTOR_SLOTS], &data),
        Err(CommandError::UnknownAction)
    );
}

#[test]
fn resident_guard_expiry_defers_only_an_earlier_cast_callback() {
    let data = party_spell_data();
    for source in [0, 4] {
        for rank in [0, 3] {
            for expire_guard in [false, true] {
                let original = party_caster(source, 301, rank, 20);
                let other = if source == 0 { 4 } else { 0 };
                let mut actors = std::array::from_fn(|slot| original.battle.actor(slot).cloned());
                actors[other] = actors[source].clone();
                let mut commands = BattleCommands::new(
                    BattleState::new(actors, Opening::PartyReady, 6, 200)
                        .with_party_magic(original.battle.party_magic().unwrap().clone()),
                );
                let guard = commands.queue_defend(other).unwrap();
                commands.advance_to(0.).unwrap();
                commands.complete(guard).unwrap();
                let id = commands
                    .queue_player_spell(source, 301, SpellTargets::Single(5), &data)
                    .unwrap();
                if rank == 0 {
                    commands.advance_to(0.).unwrap();
                    commands
                        .battle
                        .timeline_mut()
                        .set_progress(source, 0, READY_THRESHOLD, true);
                }
                let mut turns = [0; ACTOR_SLOTS];
                turns[other] = i32::from(expire_guard);
                let events = commands.advance_to_with_turns(0., turns).unwrap();
                assert_eq!(
                    events.iter().any(
                        |event| matches!(event, CommandEvent::SpellReady { id: ready, .. } if *ready == id)
                    ),
                    !expire_guard
                );
                assert_eq!(commands.find(guard).is_ok(), !expire_guard);
                if expire_guard {
                    assert_eq!(
                        commands.start_spell_presentation(id, spell_timing()),
                        Err(CommandError::NotStarted)
                    );
                    let meter = commands.battle.timeline().meter(source).unwrap();
                    assert_eq!(
                        (meter.ready, meter.action, meter.preparing, meter.held()),
                        (0, READY_THRESHOLD, true, false)
                    );
                    assert_eq!(
                        commands.advance_to(0.).unwrap(),
                        vec![CommandEvent::SpellReady {
                            id,
                            source,
                            spell_id: 301
                        }]
                    );
                }
                commands
                    .start_spell_presentation(id, spell_timing())
                    .unwrap();
                let meter = commands.battle.timeline().meter(source).unwrap();
                assert_eq!(
                    (meter.ready, meter.action, meter.preparing, meter.held()),
                    (0, 0, false, true)
                );
                assert!(commands.advance_to(0.).unwrap().is_empty());
            }
        }
    }
}

#[test]
fn entry_manager_starts_earlier_actions_next_scan_but_later_actions_in_the_same_scan() {
    let data = party_spell_data();
    for occupied_earlier in [false, true] {
        let original = party_caster(0, 301, 0, 20);
        let mut actors = std::array::from_fn(|slot| original.battle.actor(slot).cloned());
        actors[4] = actors[0].clone();
        let mut commands = BattleCommands::new(
            BattleState::new(actors, Opening::PartyReady, 6, 200)
                .with_party_magic(original.battle.party_magic().unwrap().clone()),
        );
        commands.set_running(true);
        if occupied_earlier {
            let guard = commands.queue_defend(4).unwrap();
            commands.advance_to(0.).unwrap();
            commands.complete(guard).unwrap();
        }
        assert!(commands.set_selection_source(Some(0)));
        assert!(
            commands
                .advance_before_player_manager(0.)
                .unwrap()
                .is_empty()
        );
        let id = commands
            .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
            .unwrap();
        assert!(commands.set_selection_source(None));
        let events = commands.advance_after_player_manager(0.).unwrap();
        assert_eq!(
            events.iter().any(|event| matches!(
                event, CommandEvent::SpellPreparing { id: started, .. } if *started == id
            )),
            occupied_earlier
        );
        if !occupied_earlier {
            let meter = commands.battle.timeline().meter(0).unwrap();
            assert_eq!(
                (meter.ready, meter.action, meter.preparing, meter.held()),
                (READY_THRESHOLD, 0, false, true)
            );
            assert!(commands.advance_before_player_manager(0.016).unwrap().iter().any(
                |event| matches!(event, CommandEvent::SpellPreparing { id: started, .. } if *started == id)
            ));
        }
        commands.set_paused(true);
        commands.advance_after_player_manager(0.016).unwrap();
        let meter = commands.battle.timeline().meter(0).unwrap();
        assert_eq!(
            (meter.ready, meter.action, meter.preparing, meter.held()),
            (0, 0, true, false)
        );
    }
}

#[test]
fn full_cast_callback_pool_rejects_without_accepting_or_losing_the_cast() {
    let (mut commands, profile, data) = caster();
    let id = commands
        .queue_enemy_spell(5, &profile, 215, SpellTargets::Single(0), &data)
        .unwrap();
    let pending = commands.queue[commands.find(id).unwrap()];
    commands.queue.fill(pending);
    assert_eq!(commands.advance_to(0.), Err(CommandError::QueueFull));
    assert_eq!(commands.spell_action(id).unwrap(), (5, 215));
    assert_eq!(
        commands.start_spell_presentation(id, spell_timing()),
        Err(CommandError::NotStarted)
    );
    assert!(!commands.battle.timeline().meter(5).unwrap().held());
}

#[test]
fn fourth_spell_is_instant_but_interrupted_preparation_keeps_half_readiness() {
    let (mut commands, profile, data) = caster();
    let id = commands
        .queue_enemy_spell(5, &profile, 215, SpellTargets::Single(0), &data)
        .unwrap();
    assert_eq!(
        commands.advance_to(0.0).unwrap(),
        vec![
            CommandEvent::SpellPreparing {
                id,
                source: 5,
                spell_id: 215
            },
            CommandEvent::SpellReady {
                id,
                source: 5,
                spell_id: 215
            },
        ]
    );
    assert_eq!(commands.complete(id), Err(CommandError::NotStarted));
    commands.cancel(id).unwrap();
    assert_eq!(commands.battle().timeline().meter(5).unwrap().ready, 5750);
    commands
        .battle
        .timeline_mut()
        .set_progress(5, READY_THRESHOLD, 0, false);
    let id = commands
        .queue_enemy_spell(5, &profile, 207, SpellTargets::Single(0), &data)
        .unwrap();
    commands.advance_to(0.0).unwrap();
    commands.battle.timeline_mut().cancel_action(5);
    assert_eq!(
        commands.advance_to(0.0).unwrap(),
        vec![CommandEvent::SpellCancelled {
            id,
            reason: SpellCancelReason::Interrupted
        }]
    );
    assert_eq!(commands.battle().timeline().meter(5).unwrap().ready, 5750);
    assert_eq!(commands.battle().actor(5).unwrap().vitals.current.mp, 100);
}

#[test]
fn dead_preparing_caster_is_retired_even_when_another_enemy_survives() {
    let (original, profile, data) = caster();
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = original.battle.actor(0).cloned();
    actors[5] = original.battle.actor(5).cloned();
    actors[5].as_mut().unwrap().vitals.current.hp = 1;
    actors[10] = original.battle.actor(5).cloned();
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::EnemiesReady, 1, 0));
    commands.set_running(true);
    let id = commands
        .queue_enemy_spell(5, &profile, 207, SpellTargets::Single(0), &data)
        .unwrap();
    commands.advance_to(0.).unwrap();
    assert!(commands.battle.timeline().meter(5).unwrap().preparing);
    commands.battle.resolve_physical(0, 5).unwrap();
    commands.normalize_resources();
    assert!(!commands.enemies_disabled());
    assert_eq!(
        commands.advance_to(0.).unwrap(),
        vec![CommandEvent::SpellCancelled {
            id,
            reason: SpellCancelReason::Interrupted,
        }]
    );
    assert_eq!(commands.spell_action(id), Err(CommandError::UnknownAction));
    assert_eq!(commands.battle.actor(5).unwrap().vitals.current.mp, 100);
    assert!(!commands.battle.timeline().meter(5).unwrap().held());
}

#[test]
fn lost_casting_group_never_spends_resources_or_installs_poison() {
    let (mut commands, profile, data) = caster();
    let id = commands
        .queue_enemy_spell(5, &profile, 215, SpellTargets::Single(0), &data)
        .unwrap();
    commands.advance_to(0.0).unwrap();
    commands
        .start_spell_presentation(id, spell_timing())
        .unwrap();
    let signals = SpellAnimationSignals {
        group_valid: false,
        ..spell_signals()
    };
    let result = commands
        .advance_spell_presentation(id, 2.0, signals, [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert!(result.presentation.ended && result.effect.is_none());
    commands.complete(id).unwrap();
    assert_eq!(commands.battle().actor(5).unwrap().vitals.current.mp, 100);
    assert!(
        !commands
            .battle()
            .actor(0)
            .unwrap()
            .poison
            .active
            .contains(&true)
    );
}

#[test]
fn offensive_ai_queues_real_casting_commands_without_spending_at_submission() {
    let mut saw_spell = false;
    for seed in 0..64 {
        let (mut commands, profile, data) = caster();
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(commands.battle().actor(0).unwrap().clone());
        actors[5] = Some(commands.battle().actor(5).unwrap().clone());
        commands.battle = BattleState::new(actors.clone(), Opening::EnemiesReady, seed, 0);
        let mut expected = BattleState::new(actors, Opening::EnemiesReady, seed, 0);
        let proposal = expected
            .choose_enemy_offensive_action(5, &profile, [true; ACTOR_SLOTS], &data)
            .unwrap();
        let queued = commands
            .queue_enemy_offensive_with_rest(5, &profile, [true; ACTOR_SLOTS], &data)
            .unwrap();
        assert_eq!(*commands.battle().rng(), *expected.rng());
        assert_eq!(commands.battle().actor(5).unwrap().vitals.current.mp, 100);
        match (proposal, queued) {
            (None, None) => {}
            (Some(EnemyAction::Physical { .. }), Some(id)) => {
                assert!(
                    commands.queue[commands.find(id).unwrap()]
                        .unwrap()
                        .spell
                        .is_none()
                );
            }
            (Some(EnemyAction::Spell { spell_id, target }), Some(id)) => {
                saw_spell = true;
                let spell = commands.queue[commands.find(id).unwrap()]
                    .unwrap()
                    .spell
                    .unwrap();
                assert_eq!(spell.spell_id, spell_id);
                assert_eq!(spell.targets, SpellTargets::Single(target.unwrap()));
                assert!(matches!(
                    commands.advance_to(0.0).unwrap()[0],
                    CommandEvent::SpellPreparing { .. }
                ));
            }
            _ => panic!("proposal and queued action differ"),
        }
    }
    assert!(saw_spell);
}

#[test]
fn unsupported_accepted_turn_effects_reject_before_processing_other_actors() {
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(battle().actor(0).unwrap().clone());
    let mut enemy = battle().actor(5).unwrap().clone();
    enemy.unsupported_turn_effects = true;
    actors[5] = Some(enemy);
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::EnemiesReady, 1, 0));
    commands.set_running(true);
    commands.battle.set_poison(0, 3, true).unwrap();
    // Merely existing is not a reason to reject a non-due actor.
    assert!(
        commands
            .accept_turns(idle_turns())
            .unwrap()
            .turns
            .is_empty()
    );
    for source in [0, 5] {
        commands
            .battle
            .timeline_mut()
            .set_progress(source, READY_THRESHOLD - 1, 0, false);
    }
    commands.advance_to(1.0).unwrap();
    assert_eq!(
        commands.accept_turns(idle_turns()),
        Err(TurnError::UnsupportedActor(5))
    );
    assert_eq!(commands.processed_turns(), [0; ACTOR_SLOTS]);
    assert_eq!(
        commands.battle().actor(0).unwrap().poison.remaining[3],
        32767
    );
    assert_eq!(commands.battle().actor(0).unwrap().vitals.current.hp, 10000);
}

#[test]
fn accepted_turns_gate_poison_and_do_not_drain_crossing_backlog_in_one_call() {
    let (mut commands, _, _) = caster();
    commands.battle.set_poison(0, 0, true).unwrap();
    for tick in 1..=3 {
        commands
            .battle
            .timeline_mut()
            .set_progress(0, READY_THRESHOLD - 1, 0, false);
        commands.advance_to(tick as f32).unwrap();
    }
    assert_eq!(
        commands
            .battle()
            .timeline()
            .meter(0)
            .unwrap()
            .ready_crossings,
        3
    );
    let mut gates = idle_turns();
    gates.actor_idle[0] = false;
    assert!(commands.accept_turns(gates).unwrap().turns.is_empty());
    gates.actor_idle[0] = true;
    gates.ui_open = true;
    assert!(commands.accept_turns(gates).unwrap().turns.is_empty());
    assert_eq!(commands.battle().actor(0).unwrap().poison.delay[0], 3);
    gates.ui_open = false;
    for accepted in 1..=3 {
        let report = commands.accept_turns(gates).unwrap();
        assert_eq!(report.turns.len(), 1);
        assert_eq!(report.turns[0].processed, accepted);
        assert_eq!(
            commands.battle().actor(0).unwrap().poison.delay[0],
            3 - accepted as i16
        );
    }
    assert!(commands.accept_turns(gates).unwrap().turns.is_empty());
    commands.set_paused(false);
    commands
        .battle
        .timeline_mut()
        .set_progress(0, READY_THRESHOLD - 1, 0, false);
    commands.advance_to(4.0).unwrap();
    commands.accept_turns(gates).unwrap();
    assert_eq!(commands.battle().actor(0).unwrap().vitals.current.hp, 2500);
}

#[test]
fn natural_expiry_cue_waits_for_an_accepted_crossing_in_both_titles() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (mut commands, _, _) = caster();
        commands.battle.set_game(game);
        commands.battle.set_poison(0, 2, true).unwrap();
        let role = commands.battle.actor_mut_for_test(0).unwrap();
        role.poison.delay[2] = 1;
        role.poison.remaining[2] = 1;

        let mut gates = idle_turns();
        for time in 1..=2 {
            commands.set_paused(false);
            commands
                .battle
                .timeline_mut()
                .set_progress(0, READY_THRESHOLD - 1, 0, false);
            commands.advance_to(time as f32).unwrap();
            gates.ui_open = true;
            assert!(commands.accept_turns(gates).unwrap().turns.is_empty());
            assert!(commands.battle.take_packet_audio().is_empty());
            gates.ui_open = false;
            assert_eq!(commands.accept_turns(gates).unwrap().turns.len(), 1);
            let cues = commands.battle.take_packet_audio();
            let expected = (time == 2).then_some("wd006");
            assert!(cues.iter().map(|cue| cue.name.as_str()).eq(expected));
            assert!(commands.accept_turns(gates).unwrap().turns.is_empty());
        }
    }
}

#[test]
fn round_limit_counts_only_slot_ten_and_stops_before_the_next_actor_phase() {
    let mut actors = std::array::from_fn(|_| None);
    for slot in [0, 5, 10] {
        actors[slot] = Some(battle().actor(0).unwrap().clone());
    }
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
    commands.set_running(true);
    commands.set_max_rounds(1);
    for slot in [0, 5, 10] {
        commands
            .battle
            .timeline_mut()
            .set_progress(slot, READY_THRESHOLD - 1, 0, false);
    }
    commands.advance_to(1.0).unwrap();
    let report = commands.accept_turns(idle_turns()).unwrap();
    assert_eq!(
        report.turns.iter().map(|t| t.source).collect::<Vec<_>>(),
        [0, 5, 10]
    );
    assert!(!report.round_limit_reached);
    assert_eq!(commands.rounds(), 1);
    assert!(
        commands
            .accept_turns(idle_turns())
            .unwrap()
            .round_limit_reached
    );
    assert!(commands.battle().timeline().paused());
}

#[test]
#[ignore = "requires original instruction fixtures via PAL3_CASTING_TURN_ORACLE"]
fn original_turn_acceptance_and_spell_command_phases_match() {
    let fixtures: serde_json::Value = serde_json::from_slice(
        &std::fs::read(
            std::env::var("PAL3_CASTING_TURN_ORACLE").expect("PAL3_CASTING_TURN_ORACLE"),
        )
        .unwrap(),
    )
    .unwrap();
    for case in fixtures["turns"].as_array().unwrap() {
        let slot = case["slot"].as_u64().unwrap() as usize;
        let crossings = case["crossings"].as_i64().unwrap() as i32;
        let processed = case["processed"].as_i64().unwrap() as i32;
        let mut actor = battle().actor(0).unwrap().clone();
        actor.vitals.current.hp = 100;
        actor.vitals.maximum.hp = 100;
        actor.vitals.enabled = case["enabled"].as_bool().unwrap();
        let mut actors = std::array::from_fn(|_| None);
        actors[slot] = Some(actor);
        actors[6] = Some(battle().actor(5).unwrap().clone());
        let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
        commands.set_running(true);
        for tick in 1..=crossings {
            commands
                .battle
                .timeline_mut()
                .set_progress(slot, READY_THRESHOLD - 1, 0, false);
            let mut enabled = [false; ACTOR_SLOTS];
            enabled[slot] = true;
            commands
                .battle
                .timeline_mut()
                .advance_to(tick as f32, enabled);
        }
        commands.battle.set_poison(slot, 3, true).unwrap();
        commands.processed_turns[slot] = processed;
        commands.rounds = case["rounds"].as_i64().unwrap() as i32;
        commands.max_rounds = case["limit"].as_i64().unwrap() as i32;
        commands.active = case["mode"].as_i64().unwrap() == 2;
        let mut gates = idle_turns();
        gates.actor_idle = [false; ACTOR_SLOTS];
        gates.actor_idle[slot] = case["idle"].as_bool().unwrap();
        gates.actor_idle[6] = gates.actor_idle[slot];
        gates.ui_open = case["ui"].as_bool().unwrap();
        commands.accept_turns(gates).unwrap();
        let result = &case["result"];
        assert_eq!(
            commands.processed_turns[slot],
            result["processed"].as_i64().unwrap() as i32,
            "{case}"
        );
        assert_eq!(
            commands.rounds,
            result["rounds"].as_i64().unwrap() as i32,
            "{case}"
        );
        assert_eq!(
            commands.battle().actor(slot).unwrap().vitals.current.hp,
            result["hp"].as_i64().unwrap() as i32,
            "{case}"
        );
        assert_eq!(
            commands.battle().actor(slot).unwrap().poison.remaining[3],
            result["remaining"].as_i64().unwrap() as i16,
            "{case}"
        );
        assert_eq!(
            commands.battle().timeline().paused(),
            result["paused"].as_bool().unwrap(),
            "{case}"
        );
    }
    for case in fixtures["preparations"].as_array().unwrap() {
        let (mut commands, profile, data) = caster();
        let mut actor = commands.battle().actor(5).unwrap().clone();
        actor.attributes.speed = case["speed"].as_i64().unwrap() as i32;
        let mut actors = std::array::from_fn(|_| None);
        actors[0] = Some(commands.battle().actor(0).unwrap().clone());
        actors[5] = Some(actor);
        commands.battle = BattleState::new(actors, Opening::EnemiesReady, 1, 0);
        let id = commands
            .queue_enemy_spell(5, &profile, 207, SpellTargets::Single(0), &data)
            .unwrap();
        let slot = commands.find(id).unwrap();
        commands
            .queue
            .command_mut(slot)
            .spell
            .as_mut()
            .unwrap()
            .rank = case["rank"].as_u64().unwrap() as u8;
        commands.battle.timeline_mut().set_progress(
            5,
            READY_THRESHOLD,
            case["action"].as_i64().unwrap() as i32,
            false,
        );
        commands.advance_to(0.0).unwrap();
        let slot = commands.find(id).unwrap();
        if commands.queue[slot].unwrap().spell.unwrap().phase == SpellPhase::Preparing {
            match case["phase"].as_str().unwrap() {
                "ready" => {
                    commands
                        .battle
                        .timeline_mut()
                        .set_progress(5, 0, READY_THRESHOLD, true);
                }
                "interrupted" => {
                    commands
                        .battle
                        .timeline_mut()
                        .set_progress(5, 5750, 0, false);
                }
                "defeated" => {
                    let meter = *commands.battle().timeline().meter(5).unwrap();
                    let mut actor = commands.battle().actor(5).unwrap().clone();
                    actor.vitals.enabled = false;
                    let mut actors = std::array::from_fn(|_| None);
                    actors[0] = Some(commands.battle().actor(0).unwrap().clone());
                    actors[5] = Some(actor);
                    commands.battle = BattleState::new(actors, Opening::EnemiesReady, 1, 0);
                    commands
                        .battle
                        .timeline_mut()
                        .begin_action(5, meter.action_rate);
                    commands.battle.timeline_mut().set_progress(
                        5,
                        meter.ready,
                        meter.action,
                        meter.preparing,
                    );
                }
                _ => {}
            }
            let mut silenced = [false; ACTOR_SLOTS];
            silenced[5] = case["phase"] == "silenced";
            commands
                .advance_to_with_casting_signals(0.0, [0; ACTOR_SLOTS], silenced)
                .unwrap();
        }
        let meter = commands.battle().timeline().meter(5).unwrap();
        let expected = &case["result"];
        assert_eq!(
            meter.ready,
            expected["ready"].as_i64().unwrap() as i32,
            "{case}"
        );
        assert_eq!(
            meter.action,
            expected["action"].as_i64().unwrap() as i32,
            "{case}"
        );
        assert_eq!(
            meter.preparing,
            expected["preparing"].as_bool().unwrap(),
            "{case}"
        );
        let active = commands.find(id).ok().is_some_and(|slot| {
            commands.queue[slot].unwrap().spell.unwrap().phase == SpellPhase::Preparing
        });
        assert_eq!(active, case["active"].as_bool().unwrap(), "{case}");
    }
    for case in fixtures["presentations"].as_array().unwrap() {
        let (mut commands, profile, data) = caster();
        let id = commands
            .queue_enemy_spell(5, &profile, 215, SpellTargets::Single(0), &data)
            .unwrap();
        commands.advance_to(0.0).unwrap();
        commands
            .start_spell_presentation(id, spell_timing())
            .unwrap();
        if case["done"].as_bool().unwrap() {
            commands.complete(id).unwrap();
        }
        assert_eq!(
            commands.battle().timeline().meter(5).unwrap().held(),
            case["meter"]["held"].as_bool().unwrap()
        );
    }
}

#[test]
fn twin_markers_apply_independent_hits_and_reject_duplicates_until_completion() {
    let mut actors = std::array::from_fn(|_| None);
    let mut attacker = battle().actor(0).unwrap().clone();
    attacker.hit_divisor = 2;
    attacker.weapon_subtype = 6;
    actors[1] = Some(attacker);
    actors[5] = Some(battle().actor(5).unwrap().clone());
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 6, 200));
    assert_eq!(
        commands.queue_attack(1, 5),
        Err(CommandError::UnsupportedMultiHit)
    );
    let id = commands
        .queue_attack_with_markers(
            1,
            5,
            AttackMarkers {
                primary: 10,
                secondary: 20,
            },
        )
        .unwrap();
    assert_eq!(commands.hit_frame(id, 10), Err(CommandError::NotStarted));
    commands.advance_to(0.0).unwrap();
    assert_eq!(commands.hit(id), Err(CommandError::WrongCommand));
    let before = *commands.battle().rng();
    assert!(commands.hit_frame(id, 15).unwrap().is_empty());
    assert_eq!(*commands.battle().rng(), before);
    let first = commands.hit_frame(id, 10).unwrap();
    let second = commands.hit_frame(id, 20).unwrap();
    assert_eq!((first.len(), second.len()), (1, 1));
    assert_eq!(
        commands.battle().actor(5).unwrap().vitals.current.hp,
        10000 + first[0].hp_change + second[0].hp_change
    );
    let rng = *commands.battle().rng();
    assert_eq!(
        commands.hit_frame(id, 10),
        Err(CommandError::HitAlreadyConsumed)
    );
    assert_eq!(*commands.battle().rng(), rng);
    assert!(commands.battle().timeline().meter(1).unwrap().held());
    commands.complete(id).unwrap();
    assert_eq!(commands.hit_frame(id, 20), Err(CommandError::UnknownAction));
    assert!(!commands.battle().timeline().meter(1).unwrap().held());
}

#[test]
fn suppressed_primary_and_batched_secondary_preserve_hits_after_zero_hp() {
    let mut actors = std::array::from_fn(|_| None);
    let mut attacker = battle().actor(0).unwrap().clone();
    attacker.hit_divisor = 3;
    attacker.weapon_subtype = 5;
    let mut target = battle().actor(5).unwrap().clone();
    target.vitals.current.hp = 1;
    actors[2] = Some(attacker);
    actors[5] = Some(target);
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 6, 200));
    let id = commands
        .queue_attack_with_markers(
            2,
            5,
            AttackMarkers {
                primary: 10,
                secondary: 20,
            },
        )
        .unwrap();
    commands.advance_to(0.0).unwrap();
    let before = *commands.battle().rng();
    assert!(commands.hit_frame(id, 10).unwrap().is_empty());
    assert_eq!(*commands.battle().rng(), before);
    let hits = commands.hit_frame(id, 20).unwrap();
    assert_eq!(hits.len(), 3);
    assert_eq!(
        hits.iter().map(|hit| hit.hp_change).collect::<Vec<_>>(),
        [-1, 0, 0]
    );
    assert!(commands.battle().actor(5).unwrap().vitals.enabled);
    assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 0);
    assert_eq!(
        commands.hit_frame(id, 20),
        Err(CommandError::HitAlreadyConsumed)
    );
}

#[test]
fn unsupported_sword_charge_and_unbounded_batches_reject_before_admission() {
    let mut actors = std::array::from_fn(|_| None);
    let mut sword = battle().actor(0).unwrap().clone();
    sword.magic_sword = true;
    let mut oversized = battle().actor(0).unwrap().clone();
    oversized.hit_divisor = 8;
    actors[0] = Some(sword);
    actors[2] = Some(oversized);
    actors[5] = Some(battle().actor(5).unwrap().clone());
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 6, 200));
    let markers = AttackMarkers {
        primary: 10,
        secondary: 20,
    };
    let rng = *commands.battle().rng();
    assert_eq!(
        commands.queue_attack_with_markers(0, 5, markers),
        Err(CommandError::UnsupportedMagicSword)
    );
    assert_eq!(
        commands.queue_attack_with_markers(2, 5, markers),
        Err(CommandError::UnsupportedMultiHit)
    );
    assert_eq!(commands.next_id, 0);
    assert_eq!(*commands.battle().rng(), rng);
}

#[test]
fn magic_sword_charge_advances_on_matching_markers_even_when_attack_misses() {
    use super::super::sword::MagicSwordCharge;
    let mut attacker = battle().actor(0).unwrap().clone();
    attacker.attributes.attack = 0;
    attacker.magic_sword = true;
    attacker.magic_sword_charge = Some(MagicSwordCharge::new(2224, 10));
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(attacker);
    actors[5] = Some(battle().actor(5).unwrap().clone());
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 6, 200));
    let id = commands
        .queue_attack_with_markers(
            0,
            5,
            AttackMarkers {
                primary: 10,
                secondary: 20,
            },
        )
        .unwrap();
    commands.advance_to(0.0).unwrap();
    assert_eq!(
        commands.hit_frame(id, 10).unwrap()[0].outcome,
        AttackOutcome::Miss
    );
    let charge = |commands: &BattleCommands| {
        commands
            .battle()
            .actor(0)
            .unwrap()
            .magic_sword_charge
            .unwrap()
            .charge
    };
    assert_eq!(charge(&commands), 10.0);
    assert!(commands.hit_frame(id, 15).unwrap().is_empty());
    assert_eq!(
        commands.hit_frame(id, 10),
        Err(CommandError::HitAlreadyConsumed)
    );
    assert_eq!(charge(&commands), 10.0);
    commands.hit_frame(id, 20).unwrap();
    assert_eq!(charge(&commands), 20.0);
}

#[test]
#[ignore = "requires PAL3_MULTIHIT_ORACLE"]
fn native_markers_match_routing_repeated_effects_and_rng() {
    use super::super::loot::StealPool;
    use serde::Deserialize;
    #[derive(Deserialize)]
    struct Step {
        frame: i32,
        dispatches: Vec<[i32; 4]>,
        hp: [i32; 2],
        enabled: [bool; 2],
        money: i32,
        pool: [i32; 3],
        grants: Vec<(u32, i32)>,
        seed: u32,
        draws: u32,
    }
    #[derive(Deserialize)]
    struct Case {
        source: usize,
        target: usize,
        subtype: u8,
        divisor: i32,
        markers: [i32; 2],
        variant: String,
        steps: Vec<Step>,
    }
    #[derive(Deserialize)]
    struct Oracle {
        routing: Vec<Case>,
        effects: Vec<Case>,
    }
    let oracle: Oracle = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_MULTIHIT_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    assert!(!oracle.routing.is_empty() && !oracle.effects.is_empty());
    for (effects, cases) in [(false, &oracle.routing), (true, &oracle.effects)] {
        for (index, case) in cases.iter().enumerate() {
            let mut attacker = battle().actor(0).unwrap().clone();
            attacker.hit_divisor = case.divisor;
            attacker.weapon_subtype = case.subtype;
            let mut target = battle().actor(5).unwrap().clone();
            match case.variant.as_str() {
                "lethal_target" => target.vitals.current.hp = 1,
                "lethal_reflect" => {
                    attacker.vitals.current.hp = 1;
                    target.reflect = true;
                }
                "shield" => target.vitals.money_shield = true,
                "theft" => {
                    attacker.steal_chance_percent = 100;
                    target.steal_pool = StealPool {
                        money: 37,
                        item_id: 6119,
                        item_count: 11,
                    };
                }
                _ => {}
            }
            let mut actors = std::array::from_fn(|_| None);
            actors[case.source] = Some(attacker);
            actors[case.target] = Some(target);
            let opening = if case.source < 5 {
                Opening::PartyReady
            } else {
                Opening::EnemiesReady
            };
            let mut commands = BattleCommands::new(BattleState::new(actors, opening, 6, 200));
            commands
                .battle
                .timeline_mut()
                .set_progress(case.target, 1000, 0, false);
            let id = commands
                .queue_attack_with_markers(
                    case.source,
                    case.target,
                    AttackMarkers {
                        primary: case.markers[0],
                        secondary: case.markers[1],
                    },
                )
                .unwrap();
            commands.advance_to(0.0).unwrap();
            for step in &case.steps {
                let reports = commands.hit_frame(id, step.frame).unwrap();
                assert_eq!(
                    reports.len(),
                    step.dispatches.len(),
                    "routing {effects}:{index}"
                );
                for packet in &step.dispatches {
                    assert_eq!(*packet, [0x103, 0, case.source as i32, case.target as i32]);
                }
                if effects {
                    for (side, slot) in [case.source, case.target].into_iter().enumerate() {
                        let actor = commands.battle().actor(slot).unwrap();
                        assert_eq!(
                            actor.vitals.current.hp, step.hp[side],
                            "HP {index}:{}:{slot}",
                            step.frame
                        );
                        assert_eq!(actor.vitals.enabled, step.enabled[side]);
                    }
                    let pool = commands.battle().actor(case.target).unwrap().steal_pool;
                    assert_eq!(
                        [pool.money, pool.item_id as i32, pool.item_count],
                        step.pool,
                        "pool {index}"
                    );
                    let grants: Vec<_> = reports
                        .iter()
                        .filter_map(|report| report.theft.and_then(|theft| theft.item))
                        .collect();
                    assert_eq!(grants, step.grants, "grants {index}");
                    assert_eq!(
                        (
                            commands.battle().money(),
                            commands.battle().rng().state(),
                            commands.battle().rng().draws()
                        ),
                        (step.money, step.seed, step.draws),
                        "RNG {index}:{}",
                        step.frame
                    );
                }
            }
        }
    }
    eprintln!(
        "Compared {} native marker routes and {} multi-hit effect traces",
        oracle.routing.len(),
        oracle.effects.len()
    );
}

#[test]
fn timed_turns_apply_damage_only_at_the_marker_and_reject_duplicate_callbacks() {
    let mut commands = BattleCommands::new(battle());
    commands.set_running(true);
    let id = commands.queue_attack(0, 5).unwrap();
    assert_eq!(commands.hit(id), Err(CommandError::NotStarted));
    assert_eq!(commands.queue_attack(0, 5), Err(CommandError::Busy));
    assert_eq!(
        commands.advance_to(0.125).unwrap(),
        [CommandEvent::Started {
            id,
            source: 0,
            target: 5
        },]
    );
    assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
    commands.advance_to(1.0).unwrap();
    assert_eq!(commands.battle().timeline().meter(0).unwrap().ready, 0);
    assert_eq!(commands.hit(id).unwrap().outcome, AttackOutcome::Hit);
    let hp = commands.battle().actor(5).unwrap().vitals.current.hp;
    let rng = *commands.battle().rng();
    assert_eq!(commands.hit(id), Err(CommandError::HitAlreadyConsumed));
    assert_eq!(*commands.battle().rng(), rng);
    assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, hp);
    commands.complete(id).unwrap();
    commands.advance_to(1.125).unwrap();
    assert_eq!(commands.battle().timeline().meter(0).unwrap().ready, 218);
    assert_eq!(commands.hit(id), Err(CommandError::UnknownAction));
}

#[test]
fn normal_attack_keeps_queued_column_and_samples_each_target_at_the_marker() {
    use super::super::battle::AttackPattern;

    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let mut battle = battle();
        battle.set_game(game);
        let enemy = battle.actor(5).unwrap().clone();
        for slot in [6, 8, 10] {
            battle.set_actor_for_test(slot, Some(enemy.clone()));
        }
        let attacker = battle.actor_mut_for_test(0).unwrap();
        attacker.attack_pattern = AttackPattern::Column;
        attacker.can_reach_back = true;
        attacker.reduced_pattern = true;
        let mut commands = BattleCommands::new(battle);
        commands.set_running(true);
        let markers = AttackMarkers::NATIVE;
        let id = commands.queue_attack_with_markers(0, 10, markers).unwrap();
        let mask = std::array::from_fn(|slot| matches!(slot, 6 | 10));
        assert_eq!(commands.command_targets(id), Ok(mask));
        commands
            .battle
            .actor_mut_for_test(0)
            .unwrap()
            .attack_pattern = AttackPattern::Row;
        commands.advance_to(0.125).unwrap();

        let mut notices = Vec::new();
        let packets = commands
            .hit_frame_with_notices(
                id,
                markers.primary,
                std::array::from_fn(|slot| slot != 6),
                || true,
                [false; ACTOR_SLOTS],
                |_, slot, _| {
                    notices.push(slot);
                    true
                },
                None,
            )
            .unwrap();
        let [packet] = packets.as_slice() else {
            panic!("expected one attack packet");
        };
        assert_eq!(packet.hits.len(), 2);
        assert!(
            packet
                .hits
                .iter()
                .all(|hit| hit.critical == packet.critical)
        );
        assert_eq!(packet.hits[0].outcome, AttackOutcome::Miss);
        assert_eq!(packet.hits[1].recipient, Some(10));
        assert!(packet.hits[1].hp_change < 0);
        assert_eq!(notices, [6]);

        commands
            .battle
            .actor_mut_for_test(6)
            .unwrap()
            .vitals
            .removed = true;
        let hits = commands.hit_frame(id, markers.secondary).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].recipient, Some(10));
        for untouched in [5, 6, 8] {
            assert_eq!(
                commands
                    .battle()
                    .actor(untouched)
                    .unwrap()
                    .vitals
                    .current
                    .hp,
                10000
            );
        }
    }
}

#[test]
fn normal_attack_rolls_critical_once_per_multihit_packet_even_with_no_recipients() {
    use super::super::battle::AttackPattern;

    let fixture = battle();
    let mut actor = fixture.actor(0).unwrap().clone();
    actor.attack_pattern = AttackPattern::Row;
    actor.hit_divisor = 2;
    let actors = std::array::from_fn(|slot| match slot {
        2 => Some(actor.clone()),
        5 | 7 | 10 => fixture.actor(5).cloned(),
        _ => None,
    });
    let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
    battle.set_game(crate::GameType::PAL3A);
    let mut commands = BattleCommands::new(battle);
    commands.set_running(true);
    let markers = AttackMarkers::NATIVE;
    let id = commands.queue_attack_with_markers(2, 7, markers).unwrap();
    commands.advance_to(0.125).unwrap();
    let mut draw_count = commands.battle().rng().draws();
    for (marker, expected_hits) in [(markers.primary, 3), (markers.secondary, 0)] {
        if expected_hits == 0 {
            for target in [5, 7, 10] {
                commands
                    .battle
                    .actor_mut_for_test(target)
                    .unwrap()
                    .vitals
                    .removed = true;
            }
        }
        let packets = commands
            .hit_frame_with_notices(
                id,
                marker,
                [false; ACTOR_SLOTS],
                || true,
                [false; ACTOR_SLOTS],
                |_, _, _| false,
                None,
            )
            .unwrap();
        assert_eq!(packets.len(), 2);
        for packet in packets {
            assert_eq!(packet.hits.len(), expected_hits);
            assert!(
                packet
                    .hits
                    .iter()
                    .all(|hit| hit.critical == packet.critical)
            );
        }
        draw_count += 2;
        assert_eq!(commands.battle().rng().draws(), draw_count);
    }
}

#[test]
fn normal_attack_party_masks_use_rotated_tiles_and_keep_covered_secondaries() {
    use super::super::battle::AttackPattern;

    let mut battle = battle();
    let actor = battle.actor(0).unwrap().clone();
    for (slot, formation) in [(0, 2), (1, 4), (2, 6), (3, 5), (4, 1)] {
        let mut actor = actor.clone();
        actor.formation = formation;
        battle.set_actor_for_test(slot, Some(actor));
    }
    battle.set_ground_element(1);
    battle.actor_mut_for_test(5).unwrap().attack_pattern = AttackPattern::Row;
    assert!(!battle.can_attack_back_role(5, 3));
    assert_eq!(
        battle.physical_attack_mask(5, 2),
        std::array::from_fn(|slot| matches!(slot, 0 | 2 | 3)),
    );
    battle.set_ground_element(3);
    assert_eq!(
        battle.physical_attack_mask(5, 2),
        std::array::from_fn(|slot| matches!(slot, 1 | 2 | 3)),
    );
    battle.actor_mut_for_test(5).unwrap().attack_pattern = AttackPattern::Column;
    assert_eq!(
        battle.physical_attack_mask(5, 2),
        std::array::from_fn(|slot| slot == 2),
    );
    battle.set_ground_element(4);
    assert_eq!(
        battle.physical_attack_mask(5, 2),
        std::array::from_fn(|slot| matches!(slot, 1 | 2)),
    );
}

#[test]
fn clock_errors_and_cancelled_or_reused_slots_do_not_execute_stale_commands() {
    let mut commands = BattleCommands::new(battle());
    commands.set_running(true);
    let old = commands.queue_attack(0, 5).unwrap();
    assert_eq!(
        commands.advance_to(f32::NAN),
        Err(CommandError::InvalidClock)
    );
    assert!(!commands.battle().timeline().meter(0).unwrap().held());
    commands.cancel(old).unwrap();
    let new = commands.queue_attack(0, 5).unwrap();
    assert_ne!(old, new);
    commands.advance_to(0.125).unwrap();
    assert_eq!(commands.complete(old), Err(CommandError::UnknownAction));
    commands.complete(new).unwrap();
    assert_eq!(commands.battle().actor(5).unwrap().vitals.current.hp, 10000);
    assert_eq!(commands.queue_attack(0, 5), Err(CommandError::NotReady));
}

#[test]
fn headless_host_exchanges_timed_turns_with_a_critically_wounded_enemy_ai() {
    let mut actor = battle().actor(0).unwrap().clone();
    actor.vitals.current.hp = 1200;
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(actor.clone());
    actors[5] = Some(actor);
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
    commands.set_running(true);
    let profile = EnemyAiProfile {
        role_id: 701,
        spells: [0; 4],
        uses_items: false,
    };
    let mut hits = 0;
    for frame in 1..=2000 {
        let ready: Vec<_> = commands.ready_actors().collect();
        for source in ready {
            let target = if source == 0 { 5 } else { 0 };
            if commands.battle().actor(target).unwrap().vitals.current.hp > 0 {
                if source < 5 {
                    commands.queue_attack(source, target).unwrap();
                } else {
                    commands.queue_enemy_physical(source, &profile).unwrap();
                }
            }
        }
        let events = commands.advance_to(frame as f32 / 60.0).unwrap();
        // This test host supplies animation signals immediately; the game
        // renderer must supply real markers/completion, not guessed delays.
        for event in events {
            if let CommandEvent::Started { id, .. } = event {
                if commands.hit(id).is_ok() {
                    hits += 1;
                }
                commands.complete(id).unwrap();
            }
        }
        if [0, 5]
            .iter()
            .any(|&slot| commands.battle().actor(slot).unwrap().vitals.current.hp == 0)
        {
            break;
        }
    }
    assert!(hits >= 3);
    assert!(
        [0, 5]
            .iter()
            .all(|&slot| commands.battle().actor(slot).unwrap().vitals.current.hp < 1200)
    );
    assert!(
        [0, 5]
            .iter()
            .any(|&slot| commands.battle().actor(slot).unwrap().vitals.current.hp == 0)
    );
}

#[test]
fn enemy_ai_no_choice_preserves_readiness_and_caster_rejection_is_atomic() {
    let mut actor = battle().actor(0).unwrap().clone();
    actor.normal_attack = 924;
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(actor.clone());
    actors[5] = Some(actor);
    let state = BattleState::new(actors, Opening::EnemiesReady, 0, 0);
    let mut commands = BattleCommands::new(state);
    let profile = EnemyAiProfile {
        role_id: 701,
        spells: [0; 4],
        uses_items: false,
    };
    assert_eq!(commands.queue_enemy_physical(5, &profile), Ok(None));
    assert_eq!(commands.battle().rng().draws(), 8);
    assert_eq!(
        commands.battle().timeline().meter(5).unwrap().ready,
        READY_THRESHOLD
    );
    let mut caster = profile.clone();
    caster.spells[0] = 210;
    let before = *commands.battle().rng();
    assert_eq!(
        commands.queue_enemy_physical(5, &caster),
        Err(CommandError::Ai(AiError::UnsupportedCasting))
    );
    assert_eq!(*commands.battle().rng(), before);
    let mut queued = None;
    for _ in 0..64 {
        queued = commands.queue_enemy_physical(5, &profile).unwrap();
        if queued.is_some() {
            break;
        }
    }
    let id = queued.expect("the native retry path eventually proposes an attack");
    commands.set_running(true);
    assert_eq!(
        commands.advance_to(0.0).unwrap(),
        [CommandEvent::Started {
            id,
            source: 5,
            target: 0
        },]
    );
    assert!(commands.hit(id).unwrap().hp_change < 0);
    commands.complete(id).unwrap();
}

#[test]
fn enemy_area_heal_targets_living_enemies_not_party() {
    use fileformats::pal3::gdb::{MagicDefinition, RoleDefinition};
    let mut heal500 = [0i16; 12];
    heal500[0] = 500;
    let profile = EnemyAiProfile {
        role_id: 701,
        spells: [303, 0, 0, 0],
        uses_items: false,
    };
    let data = crate::openpal3::loaders::stats::test_data_with_combat(
        &[RoleDefinition {
            id: 701,
            spells: profile.spells,
            spell_levels: [1, 0, 0, 0],
            ..Default::default()
        }],
        &[MagicDefinition {
            id: 303,
            kind: 3,
            target_mode: 2,
            mp_cost: 20,
            resource_amounts: heal500,
            prerequisite: -1,
            ..Default::default()
        }],
    );
    let mut base = battle().actor(0).unwrap().clone();
    base.vitals.current.hp = 4000;
    base.vitals.maximum.hp = 10000;
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(base.clone());
    actors[5] = Some(base.clone());
    actors[6] = Some(base);
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::EnemiesReady, 1, 0));
    let id = (0..64)
        .find_map(|_| {
            commands
                .queue_enemy_offensive_with_markers(5, &profile, [true; ACTOR_SLOTS], &data, None)
                .unwrap()
        })
        .expect("area heal queued");
    commands.set_running(true);
    commands.advance_to(0.0).unwrap();
    commands.advance_to(4.0).unwrap();
    commands.advance_to(4.0).unwrap();
    commands
        .start_spell_presentation(id, spell_timing())
        .unwrap();
    let out = commands
        .advance_spell_presentation(id, 1.0, spell_signals(), [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert_eq!(out.effect.unwrap().mp_change, -20);
    assert_eq!(commands.battle().actor(0).unwrap().vitals.current.hp, 4000);
    assert!(commands.battle().actor(5).unwrap().vitals.current.hp > 4000);
    assert!(commands.battle().actor(6).unwrap().vitals.current.hp > 4000);
}

#[test]
fn marker_aware_physical_ai_preserves_no_choice_and_requires_authored_hit() {
    let actor = battle().actor(0).unwrap().clone();
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(actor.clone());
    actors[5] = Some(actor);
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::EnemiesReady, 0, 0));
    let profile = EnemyAiProfile {
        role_id: 701,
        spells: [0; 4],
        uses_items: false,
    };
    let queue = |commands: &mut BattleCommands| {
        commands.queue_enemy_physical_with_markers(
            5,
            &profile,
            [true; ACTOR_SLOTS],
            Some(AttackMarkers::NATIVE),
        )
    };
    assert_eq!(queue(&mut commands), Ok(None));
    assert_eq!(
        commands.battle().timeline().meter(5).unwrap().ready,
        READY_THRESHOLD
    );
    assert_eq!(commands.battle().rng().draws(), 8);
    let id = (0..64).find_map(|_| queue(&mut commands).unwrap()).unwrap();
    commands.set_running(true);
    assert_eq!(
        commands.advance_to(0.).unwrap(),
        [CommandEvent::Started {
            id,
            source: 5,
            target: 0
        }]
    );
    assert_eq!(commands.hit(id), Err(CommandError::WrongCommand));
    let hp = commands.battle().actor(0).unwrap().vitals.current.hp;
    assert!(commands.hit_frame(id, 0).unwrap().is_empty());
    assert_eq!(commands.battle().actor(0).unwrap().vitals.current.hp, hp);
    assert!(
        commands
            .hit_frame(id, AttackMarkers::NATIVE.primary)
            .unwrap()[0]
            .hp_change
            < 0
    );
    assert_eq!(
        commands.hit_frame(id, AttackMarkers::NATIVE.primary),
        Err(CommandError::HitAlreadyConsumed)
    );
}

#[test]
fn verified_rest_snapshot_allows_enemy_choice_during_another_actors_animation() {
    let mut actor = battle().actor(0).unwrap().clone();
    actor.vitals.current.hp = 1200;
    let mut actors = std::array::from_fn(|_| None);
    for slot in [0, 1, 5] {
        actors[slot] = Some(actor.clone());
    }
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 6, 0));
    commands.set_running(true);
    let party_action = commands.queue_attack(0, 5).unwrap();
    commands.advance_to(10.0).unwrap();
    let profile = EnemyAiProfile {
        role_id: 701,
        spells: [0; 4],
        uses_items: false,
    };
    let before = *commands.battle().rng();
    assert_eq!(
        commands.queue_enemy_physical(5, &profile),
        Err(CommandError::Ai(AiError::UnsupportedPresentation))
    );
    assert_eq!(*commands.battle().rng(), before);
    let mut rest = [true; ACTOR_SLOTS];
    rest[0] = false;
    let enemy_action = commands
        .queue_enemy_physical_with_rest(5, &profile, rest)
        .unwrap()
        .unwrap();
    assert_eq!(commands.battle().rng().draws(), 3);
    assert_eq!(
        commands.advance_to(10.0).unwrap(),
        [CommandEvent::Started {
            id: enemy_action,
            source: 5,
            target: 1
        }]
    );
    assert_eq!(commands.battle().actor(1).unwrap().vitals.current.hp, 1200);
    commands.complete(enemy_action).unwrap();
    commands.complete(party_action).unwrap();
}

#[test]
fn defend_activates_at_its_marker_and_completion_retains_guard_until_readiness() {
    let mut baseline = battle();
    let expected_damage = baseline.resolve_physical(5, 0).unwrap().hp_change;
    let mut commands = BattleCommands::new(battle());
    commands.set_running(true);
    commands.set_paused(true);
    let guard = commands.queue_defend(0).unwrap();
    assert_eq!(
        commands.activate_defend(guard),
        Err(CommandError::NotStarted)
    );
    assert_eq!(commands.hit(guard), Err(CommandError::WrongCommand));
    assert_eq!(
        commands.advance_to(0.0).unwrap(),
        [CommandEvent::DefendStarted {
            id: guard,
            source: 0
        }]
    );
    assert!(!commands.battle().timeline().meter(0).unwrap().held());
    assert_eq!(commands.battle().timeline().meter(0).unwrap().ready, 0);
    assert!(!commands.battle().actor(0).unwrap().vitals.defending);
    let rng = *commands.battle().rng();
    commands.activate_defend(guard).unwrap();
    assert_eq!(
        commands.activate_defend(guard),
        Err(CommandError::GuardAlreadyActivated)
    );
    assert_eq!(*commands.battle().rng(), rng);
    commands
        .battle
        .timeline_mut()
        .set_progress(5, READY_THRESHOLD, 0, false);
    let enemy = commands.queue_attack(5, 0).unwrap();
    commands.advance_to(1.0).unwrap();
    assert_eq!(
        commands.activate_defend(enemy),
        Err(CommandError::WrongCommand)
    );
    assert_eq!(commands.hit(enemy).unwrap().hp_change, expected_damage / 2);
    commands.complete(guard).unwrap();
    assert!(commands.battle().actor(0).unwrap().vitals.defending);
    assert_eq!(
        commands.complete(guard),
        Err(CommandError::PresentationAlreadyCompleted)
    );
    commands
        .battle
        .timeline_mut()
        .set_progress(0, READY_THRESHOLD, 0, false);
    let attack = commands.queue_attack(0, 5).unwrap();
    assert_eq!(
        commands.advance_to(1.0).unwrap(),
        [
            CommandEvent::DefendEnded {
                id: guard,
                source: 0
            },
            CommandEvent::Started {
                id: attack,
                source: 0,
                target: 5
            },
        ]
    );
    assert!(!commands.battle().actor(0).unwrap().vitals.defending);
    assert_eq!(
        commands.activate_defend(guard),
        Err(CommandError::UnknownAction)
    );
    assert_eq!(commands.complete(guard), Err(CommandError::UnknownAction));
    assert!(commands.battle().timeline().meter(0).unwrap().held());
    commands.complete(attack).unwrap();
    commands.complete(enemy).unwrap();
}

#[test]
fn defend_expiry_uses_processed_turn_snapshots_and_active_mode_not_clock_pause() {
    let mut commands = BattleCommands::new(battle());
    commands.set_paused(true);
    let guard = commands.queue_defend(0).unwrap();
    let mut turns = [0; ACTOR_SLOTS];
    turns[0] = 3;
    commands.advance_to_with_turns(0.0, turns).unwrap();
    commands.activate_defend(guard).unwrap();
    turns[0] = 4;
    assert_eq!(
        commands.advance_to_with_turns(f32::NAN, turns),
        Err(CommandError::InvalidClock)
    );
    assert_eq!(commands.processed_turns[0], 3);
    assert!(commands.battle().actor(0).unwrap().vitals.defending);
    assert_eq!(
        commands.advance_to_with_turns(0.0, turns).unwrap(),
        [CommandEvent::DefendEnded {
            id: guard,
            source: 0
        }]
    );
    assert_eq!(commands.battle().timeline().meter(0).unwrap().ready, 0);
    commands
        .battle
        .timeline_mut()
        .set_progress(0, READY_THRESHOLD, 0, false);
    let guard = commands.queue_defend(0).unwrap();
    commands.advance_to(0.0).unwrap();
    commands.activate_defend(guard).unwrap();
    commands.set_active(false);
    assert_eq!(commands.queue_defend(5), Err(CommandError::NotActive));
    assert_eq!(commands.queue_attack(0, 5), Err(CommandError::NotActive));
    let profile = EnemyAiProfile {
        role_id: 701,
        spells: [0; 4],
        uses_items: false,
    };
    assert_eq!(
        commands.queue_enemy_physical(5, &profile),
        Err(CommandError::NotActive)
    );
    assert_eq!(
        commands.queue_enemy_physical_with_rest(5, &profile, [true; ACTOR_SLOTS]),
        Err(CommandError::NotActive)
    );
    assert_eq!(commands.ready_actors().next(), None);
    assert!(commands.battle().actor(0).unwrap().vitals.defending);
    assert_eq!(
        commands.advance_to(0.0).unwrap(),
        [CommandEvent::DefendEnded {
            id: guard,
            source: 0
        }]
    );
    assert!(!commands.battle().actor(0).unwrap().vitals.defending);
}

#[test]
fn full_command_queue_rejects_without_consuming_an_id_or_readiness() {
    let mut commands = BattleCommands::new(battle());
    for _ in 0..1023 {
        commands.insert_command(4, 5, CommandKind::Attack).unwrap();
    }
    let next_id = commands.next_id;
    let generation = commands.queue.generation;
    let rng = *commands.battle().rng();
    assert_eq!(commands.queue_attack(0, 5), Err(CommandError::QueueFull));
    assert_eq!(commands.queue_defend(0), Err(CommandError::QueueFull));
    assert_eq!(commands.next_id, next_id);
    assert_eq!(commands.queue.generation, generation);
    assert_eq!(*commands.battle().rng(), rng);
    assert_eq!(
        commands.battle().timeline().meter(0).unwrap().ready,
        READY_THRESHOLD
    );
}

#[test]
#[ignore = "requires PAL3_COMMAND_CAPACITY_ORACLE from local original allocation"]
fn original_command_capacity_reserves_the_player_manager_and_reuses_action_holes() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_COMMAND_CAPACITY_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let data = party_spell_data();
    for case in native["cases"].as_array().unwrap() {
        let original = party_caster(0, 301, 0, 20);
        let mut actors = std::array::from_fn(|slot| original.battle.actor(slot).cloned());
        actors[8] = actors[5].clone();
        let mut commands = BattleCommands::new(
            BattleState::new(actors, Opening::PartyReady, 6, 200)
                .with_party_magic(original.battle.party_magic().unwrap().clone()),
        );
        commands
            .set_player_manager_slot_for_test(case["permanent_slot"].as_u64().unwrap() as usize);
        assert!(commands.set_selection_source(Some(0)));
        for _ in 0..case["occupied_actions"].as_u64().unwrap() {
            commands.insert_command(4, 5, CommandKind::Attack).unwrap();
        }
        let request = |commands: &mut BattleCommands| match case["packet"][0].as_u64().unwrap() {
            0x103 => commands.queue_attack(0, 8),
            0x105 => commands.queue_player_spell(0, 301, SpellTargets::Single(8), &data),
            0x109 => commands.queue_defend(0),
            _ => unreachable!(),
        };
        let seed = *commands.battle.rng();
        let next_id = commands.next_id;
        let magic = commands.battle.party_magic().unwrap().clone();
        assert_eq!(request(&mut commands), Err(CommandError::QueueFull));
        assert_eq!(commands.next_id, next_id);
        assert_eq!(*commands.battle.rng(), seed);
        assert_eq!(commands.battle.party_magic().unwrap(), &magic);
        let meter = commands.battle.timeline().meter(0).unwrap();
        assert_eq!(
            (meter.ready, meter.action, meter.preparing, meter.held()),
            (READY_THRESHOLD, 0, false, true)
        );
        let hole = case["freed_slot"].as_u64().unwrap() as usize;
        commands.queue.set(hole, None);
        let id = request(&mut commands).unwrap();
        assert_eq!(commands.find(id).unwrap(), hole);
        assert_eq!(request(&mut commands), Err(CommandError::Busy));
        assert_eq!(commands.battle.actor(0).unwrap().vitals.current.mp, 100);
    }
}

#[test]
fn theft_hit_publishes_inventory_once_and_does_not_repeat_pool_depletion() {
    use super::super::loot::StealPool;
    let mut party = battle().actor(0).unwrap().clone();
    party.steal_chance_percent = 100;
    let mut enemy = battle().actor(5).unwrap().clone();
    enemy.steal_pool = StealPool {
        money: 37,
        item_id: 6119,
        item_count: 11,
    };
    let mut actors = std::array::from_fn(|_| None);
    actors[0] = Some(party);
    actors[5] = Some(enemy);
    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 6, 200));
    let id = commands.queue_attack(0, 5).unwrap();
    commands.advance_to(0.0).unwrap();
    let mut allocations = 0;
    let theft = commands
        .hit_with_theft_notice(id, || {
            allocations += 1;
            true
        })
        .unwrap()
        .theft
        .unwrap();
    let pool = commands.battle().actor(5).unwrap().steal_pool;
    assert_eq!(allocations, 1);
    assert_eq!(theft.money, 37 - pool.money);
    assert_eq!(theft.item, Some((6119, 11 - pool.item_count)));
    assert_eq!(commands.battle().money(), 200 + theft.money);
    let rng = *commands.battle().rng();
    assert_eq!(
        commands.hit_with_theft_notice(id, || panic!("duplicate hit")),
        Err(CommandError::HitAlreadyConsumed)
    );
    assert_eq!(commands.battle().actor(5).unwrap().steal_pool, pool);
    assert_eq!(*commands.battle().rng(), rng);
}

#[test]
#[ignore = "requires PAL3_DEFEND_ORACLE"]
fn original_defend_start_activation_and_expiry_match() {
    use serde::Deserialize;
    #[derive(Debug, Deserialize, PartialEq)]
    struct Snapshot {
        ready: i32,
        action: i32,
        held: bool,
        preparing: bool,
        defending: bool,
        active: bool,
        captured_turn: i32,
    }
    #[derive(Deserialize)]
    struct Case {
        source: usize,
        held: bool,
        ready: i32,
        turn: i32,
        marker: bool,
        mode: i32,
        later_ready: i32,
        later_turn: i32,
        initial: Snapshot,
        activation: Snapshot,
        #[serde(rename = "final")]
        final_state: Snapshot,
        callbacks: Vec<u32>,
    }
    #[derive(Deserialize)]
    struct Oracle {
        cases: Vec<Case>,
    }
    let oracle: Oracle = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_DEFEND_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    assert!(!oracle.cases.is_empty());
    for (index, case) in oracle.cases.iter().enumerate() {
        let actor = battle().actor(0).unwrap().clone();
        let mut actors = std::array::from_fn(|_| None);
        actors[case.source] = Some(actor);
        let mut state = BattleState::new(actors, Opening::Normal, 6, 0);
        state
            .timeline_mut()
            .set_progress(case.source, case.ready, 500, true);
        state.timeline_mut().hold_actor(case.source, case.held);
        let mut commands = BattleCommands::new(state);
        let id = commands
            .insert_command(case.source, case.source, CommandKind::Defend)
            .unwrap();
        let snapshot = |commands: &BattleCommands| {
            let meter = commands.battle().timeline().meter(case.source).unwrap();
            let command = commands
                .queue
                .iter()
                .flatten()
                .find(|command| command.id == id);
            Snapshot {
                ready: meter.ready,
                action: meter.action,
                held: meter.held(),
                preparing: meter.preparing,
                defending: commands
                    .battle()
                    .actor(case.source)
                    .unwrap()
                    .vitals
                    .defending,
                active: command.is_some(),
                captured_turn: command.map_or(0, |command| command.captured_turn),
            }
        };
        let rng = *commands.battle().rng();
        let mut turns = [0; ACTOR_SLOTS];
        turns[case.source] = case.turn;
        commands.advance_to_with_turns(0.0, turns).unwrap();
        assert_eq!(snapshot(&commands), case.initial, "start {index}");
        if case.marker {
            commands.activate_defend(id).unwrap();
        }
        assert_eq!(snapshot(&commands), case.activation, "activation {index}");
        commands
            .battle
            .timeline_mut()
            .set_progress(case.source, case.later_ready, 0, false);
        turns[case.source] = case.later_turn;
        commands.set_active(case.mode == 2);
        commands.advance_to_with_turns(0.0, turns).unwrap();
        assert_eq!(snapshot(&commands), case.final_state, "expiry {index}");
        assert_eq!(*commands.battle().rng(), rng);
        assert_eq!(case.callbacks, [0x4fe550, 0x5014e0, 0x4fe600]);
    }
    eprintln!(
        "Compared {} native defend lifecycle traces",
        oracle.cases.len()
    );
}

#[test]
#[ignore = "requires PAL3_COMMAND_ORACLE"]
fn original_melee_start_and_completion_match_meter_transitions() {
    use serde::Deserialize;
    #[derive(Deserialize)]
    struct Input {
        source: usize,
        ready: i32,
        action: i32,
        held: bool,
        done: bool,
    }
    #[derive(Deserialize)]
    struct ResultState {
        ready: i32,
        action: i32,
        preparing: bool,
        held: bool,
        active: bool,
        callbacks: Vec<u32>,
    }
    #[derive(Deserialize)]
    struct Case {
        input: Input,
        result: ResultState,
    }
    #[derive(Deserialize)]
    struct Oracle {
        cases: Vec<Case>,
    }
    let oracle: Oracle = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_COMMAND_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    assert!(!oracle.cases.is_empty());
    for (index, case) in oracle.cases.iter().enumerate() {
        let mut battle = battle();
        // These fixtures exercise the handler after command admission; its
        // meter reset is unconditional even for non-ready raw input.
        let source = case.input.source;
        let target = if source < 5 { 5 } else { 0 };
        let template = battle.actor(0).unwrap().clone();
        // Rebuild the roster to cover all native party/enemy slot boundaries.
        let mut actors = std::array::from_fn(|_| None);
        actors[source] = Some(template.clone());
        actors[target] = Some(template);
        battle = BattleState::new(actors, Opening::Normal, 1, 0);
        battle
            .timeline_mut()
            .set_progress(source, case.input.ready, case.input.action, true);
        battle.timeline_mut().hold_actor(source, case.input.held);
        let mut commands = BattleCommands::new(battle);
        let id = ActionId(1);
        commands.queue.set(
            0,
            Some(PendingCommand {
                id,
                source,
                target,
                started: false,
                hit_consumed: false,
                kind: CommandKind::Attack,
                captured_turn: 0,
                presentation_done: false,
                markers: None,
                attack_targets: std::array::from_fn(|slot| slot == target),
                consumed_markers: 0,
                spell: None,
                flee: None,
                item: None,
                skill: None,
                combined: None,
            }),
        );
        commands.advance_to(0.0).unwrap();
        if case.input.done {
            commands.complete(id).unwrap();
        }
        let meter = commands.battle().timeline().meter(source).unwrap();
        assert_eq!(
            (
                meter.ready,
                meter.action,
                meter.preparing,
                meter.held(),
                commands.find(id).is_ok()
            ),
            (
                case.result.ready,
                case.result.action,
                case.result.preparing,
                case.result.held,
                case.result.active
            ),
            "native command {index}"
        );
        assert_eq!(
            case.result.callbacks,
            [0x4fe550, 0x4fe660, 0x4fece0, 0x4fefb0, 0x4fe600,],
            "native callback sequence {index}"
        );
    }
    eprintln!(
        "Compared {} native ordinary-command lifecycle cases",
        oracle.cases.len()
    );
}

#[test]
fn flee_command_prepares_and_resolves_like_native_action_8() {
    let mut battle = battle();
    {
        let hero = battle.actor_mut_for_test(0).unwrap();
        hero.level = 10;
        hero.attributes.speed = 10;
        hero.attributes.luck = 20;
    }
    battle
        .timeline_mut()
        .set_progress(0, super::super::timeline::READY_THRESHOLD, 0, false);

    let mut commands = BattleCommands::new(battle);
    commands.set_running(true);
    let id = commands.queue_flee(0).unwrap();
    let start = commands.advance_to(0.0).unwrap();
    assert!(start.iter().any(
        |event| matches!(event, CommandEvent::FleePreparing { id: eid, source: 0 } if *eid == id)
    ));
    // Native 0x5152c8: speed 10 -> ((10 << 3) + 0x14) = 100 prep rate.
    assert_eq!(
        commands.battle().timeline().meter(0).unwrap().action_rate,
        100
    );
    assert!(commands.battle().timeline().meter(0).unwrap().preparing);

    let mut ready = false;
    for step in 1..=200 {
        let events = commands.advance_to(step as f32 * 0.05).unwrap();
        if events.iter().any(
            |event| matches!(event, CommandEvent::FleeReady { id: eid, source: 0 } if *eid == id),
        ) {
            ready = true;
            break;
        }
    }
    assert!(ready, "Flee preparation must reach FleeReady");

    // Failure resets ATB and frees the command slot.
    assert!(!commands.resolve_flee(id, false, true).unwrap());
    assert!(commands.find(id).is_err());
    assert!(!commands.battle().timeline().meter(0).unwrap().preparing);
    assert_eq!(commands.battle().timeline().meter(0).unwrap().ready, 0);

    // Success pauses the battle timeline.
    commands.battle_mut_for_test().timeline_mut().set_progress(
        0,
        super::super::timeline::READY_THRESHOLD,
        0,
        false,
    );
    let id2 = commands.queue_flee(0).unwrap();
    let mut ready2 = false;
    let base = 11.0_f32;
    for step in 0..=200 {
        let events = commands.advance_to(base + step as f32 * 0.05).unwrap();
        if events.iter().any(
            |event| matches!(event, CommandEvent::FleeReady { id: eid, source: 0 } if *eid == id2),
        ) {
            ready2 = true;
            break;
        }
    }
    assert!(ready2);
    assert!(commands.resolve_flee(id2, true, false).unwrap());
    assert!(commands.find(id2).is_err());
    assert!(commands.battle().timeline().paused());
}

#[test]
fn item_command_emits_item_ready_and_cancels_when_source_disabled() {
    use crate::openpal3::{
        loaders::stats::test_data_with_items, states::inventory::InventoryState,
    };
    use fileformats::pal3::gdb::ItemDefinition;

    let mut heal = ItemDefinition {
        id: 6311,
        name: "止血草".into(),
        category: 1,
        use_kind: 0,
        use_scope: 1,
        use_context: 1,
        ..Default::default()
    };
    heal.amounts[0] = 40;
    let data = test_data_with_items(&[heal]);
    let mut inventory = InventoryState::default();
    inventory.add_stack(6311, 2);

    let mut battle = battle();
    battle
        .timeline_mut()
        .set_progress(0, super::super::timeline::READY_THRESHOLD, 0, false);
    battle.actor_mut_for_test(0).unwrap().vitals.current.hp = 50;
    let mut commands = BattleCommands::new(battle);
    commands.set_running(true);

    let id = commands
        .queue_player_item(0, 6311, SpellTargets::Single(0), &inventory, &data)
        .unwrap();
    let events = commands.advance_to(0.05).unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, CommandEvent::ItemReady { id: eid, source: 0 } if *eid == id))
    );
    let mut notices = 0usize;
    let rep = commands
        .resolve_player_item_command_with_notices(
            id,
            &mut inventory,
            &data,
            [true; ACTOR_SLOTS],
            |_, _, _| {
                notices += 1;
                true
            },
        )
        .unwrap();
    assert_eq!(rep.item_id, 6311);
    assert_eq!(rep.targets[0].hp_change, 40);
    assert!(notices >= 1);
    assert_eq!(inventory.quantity(6311), 1);
    assert!(commands.find(id).is_err());

    // If the queued actor is disabled before root-scan, emit ItemCancelled and keep inventory.
    commands.battle_mut_for_test().timeline_mut().set_progress(
        0,
        super::super::timeline::READY_THRESHOLD,
        0,
        false,
    );
    let id2 = commands
        .queue_player_item(0, 6311, SpellTargets::Single(0), &inventory, &data)
        .unwrap();
    commands
        .battle_mut_for_test()
        .actor_mut_for_test(0)
        .unwrap()
        .vitals
        .enabled = false;
    let events = commands.advance_to(0.10).unwrap();
    assert!(
        events.iter().any(
            |e| matches!(e, CommandEvent::ItemCancelled { id: eid, source: 0 } if *eid == id2)
        )
    );
    assert_eq!(inventory.quantity(6311), 1);
    assert!(commands.find(id2).is_err());
}

#[test]
fn skill_command_emits_skill_ready_deducts_qi_and_cancels_when_source_disabled() {
    use crate::openpal3::{loaders::stats::test_data_with_magic, states::magic::MagicState};
    use fileformats::pal3::gdb::MagicDefinition;

    let mut heal_skill = MagicDefinition {
        id: 4110,
        kind: 0,
        target_mode: 1,
        qi_cost: 25,
        prerequisite: -1,
        name: "润物无声".into(),
        usable_by: [true, false, false, false, false],
        ..Default::default()
    };
    heal_skill.resource_amounts[0] = 30; // 30% of max HP for single-ally skill

    let mut attack_skill = MagicDefinition {
        id: 4111,
        kind: 0,
        target_mode: 4,
        qi_cost: 20,
        prerequisite: -1,
        name: "飞岩术".into(),
        usable_by: [true, false, false, false, false],
        ..Default::default()
    };
    attack_skill.resource_amounts[0] = -100; // flat -100 with native ±10% enemy variance

    let mut gated_steal = MagicDefinition {
        id: 0x1005,
        kind: 0,
        target_mode: 3,
        qi_cost: 10,
        prerequisite: -1,
        name: "飞龙探云手".into(),
        usable_by: [true, false, false, false, false],
        ..Default::default()
    };
    gated_steal.resource_amounts[0] = -10;

    let data = test_data_with_magic(&[heal_skill, attack_skill, gated_steal]);
    let mut magic = MagicState::default();
    magic.learn(0, 4110, &data);
    magic.learn(0, 4111, &data);
    magic.learn(0, 0x1005, &data);

    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    actors[0] = Some(PhysicalActor::new(
        10,
        Attributes {
            hp: 200,
            qi: 100,
            mp: 100,
            ..Default::default()
        },
        Resources {
            hp: 100,
            qi: 60,
            mp: 100,
        },
    ));
    actors[5] = Some(PhysicalActor::new(
        10,
        Attributes {
            hp: 300,
            qi: 0,
            mp: 0,
            ..Default::default()
        },
        Resources {
            hp: 300,
            qi: 0,
            mp: 0,
        },
    ));
    actors[6] = actors[5].clone();
    let battle = BattleState::new(actors, Opening::PartyReady, 1, 0).with_party_magic(magic);
    let mut commands = BattleCommands::new(battle);

    // Single-ally skill applies percent HP heal (+30% of 200 = +60) and deducts 25 Qi.
    let id = commands
        .queue_player_skill(0, 4110, SpellTargets::Single(0), None, &data)
        .unwrap();
    let events = commands.advance_to(0.05).unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, CommandEvent::SkillReady { id: eid, source: 0 } if *eid == id))
    );
    let mut notices = 0usize;
    let rep = commands
        .resolve_player_skill_command_with_notices(
            id,
            None,
            &data,
            [true; ACTOR_SLOTS],
            |_, _, _| {
                notices += 1;
                true
            },
        )
        .unwrap();
    assert_eq!(rep.skill_id, 4110);
    assert_eq!(rep.targets[0].hp_change, 60);
    assert_eq!(commands.battle().actor(0).unwrap().vitals.current.hp, 160);
    assert_eq!(commands.battle().actor(0).unwrap().vitals.current.qi, 35);
    assert!(notices >= 1);
    assert!(commands.find(id).is_err());

    // A group skill still hits the surviving target if another dies before impact.
    commands.battle_mut_for_test().timeline_mut().set_progress(
        0,
        super::super::timeline::READY_THRESHOLD,
        0,
        false,
    );
    let targets = SpellTargets::Group(std::array::from_fn(|slot| matches!(slot, 5 | 6)));
    let id_atk = commands
        .queue_player_skill(0, 4111, targets, None, &data)
        .unwrap();
    let events = commands.advance_to(0.10).unwrap();
    assert!(
        events.iter().any(
            |e| matches!(e, CommandEvent::SkillReady { id: eid, source: 0 } if *eid == id_atk)
        )
    );
    commands
        .battle_mut_for_test()
        .actor_mut_for_test(6)
        .unwrap()
        .vitals
        .current
        .hp = 0;
    let rep = commands
        .resolve_player_skill_command(id_atk, None, &data)
        .unwrap();
    assert_eq!(rep.targets.len(), 1);
    assert_eq!(rep.targets[0].target, 5);
    assert!((-109..=-91).contains(&rep.targets[0].hp_change));
    assert_eq!(commands.battle().actor(0).unwrap().vitals.current.qi, 15);

    // If source is disabled before root-scan, emit SkillCancelled and keep Qi intact.
    commands.battle_mut_for_test().timeline_mut().set_progress(
        0,
        super::super::timeline::READY_THRESHOLD,
        0,
        false,
    );
    commands
        .battle_mut_for_test()
        .actor_mut_for_test(0)
        .unwrap()
        .vitals
        .current
        .qi = 30;
    let id_cancel = commands
        .queue_player_skill(
            0,
            4111,
            SpellTargets::Group(std::array::from_fn(|slot| slot == 5)),
            None,
            &data,
        )
        .unwrap();
    commands
        .battle_mut_for_test()
        .actor_mut_for_test(0)
        .unwrap()
        .vitals
        .enabled = false;
    let events = commands.advance_to(0.15).unwrap();
    assert!(events.iter().any(
        |e| matches!(e, CommandEvent::SkillCancelled { id: eid, source: 0 } if *eid == id_cancel)
    ));
    assert_eq!(commands.battle().actor(0).unwrap().vitals.current.qi, 30);
    assert!(commands.find(id_cancel).is_err());
}

#[test]
fn magic_sword_command_validates_resolves_resets_charge_and_cancels_when_uncharged() {
    use crate::openpal3::loaders::stats::test_data_with_magic;
    use fileformats::pal3::gdb::MagicDefinition;

    let mut mj_attack = MagicDefinition {
        id: 4901,
        kind: 1,
        target_mode: 4, // all enemies
        qi_cost: 0,
        prerequisite: -1,
        name: "雷动九天".into(),
        usable_by: [true, false, false, false, false],
        ..Default::default()
    };
    mj_attack.resource_amounts[0] = -120;

    let data = test_data_with_magic(&[mj_attack]);

    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    let mut hero = PhysicalActor::new(
        10,
        Attributes {
            hp: 200,
            qi: 100,
            mp: 100,
            ..Default::default()
        },
        Resources {
            hp: 200,
            qi: 100,
            mp: 100,
        },
    );
    hero.magic_sword = true;
    hero.magic_sword_charge = Some(super::super::sword::MagicSwordCharge {
        spell_id: 4901,
        charge: 199.9,
        gain_per_marker: 25,
    });
    actors[0] = Some(hero);
    for slot in [5, 6] {
        actors[slot] = Some(PhysicalActor::new(
            10,
            Attributes {
                hp: 300,
                qi: 0,
                mp: 0,
                ..Default::default()
            },
            Resources {
                hp: 300,
                qi: 0,
                mp: 0,
            },
        ));
    }

    let mut commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));

    // Charge at threshold (199.9) must be rejected; native 0x4dc284 requires strictly > 199.9.
    assert!(commands.queue_magic_sword(0, &data).is_err());
    // Non-slot-0 actors cannot release Magic Sword (native 0x514610 hardcodes source = 0).
    assert!(commands.queue_magic_sword(1, &data).is_err());

    // Raise charge above 199.9 -> queue succeeds, root-scan emits MagicSwordReady,
    // resolution hits both enemies and resets charge to 0.0 + ATB progress to 0.
    commands
        .battle_mut_for_test()
        .actor_mut_for_test(0)
        .unwrap()
        .magic_sword_charge
        .as_mut()
        .unwrap()
        .charge = 200.0;
    let id = commands.queue_magic_sword(0, &data).unwrap();
    let events = commands.advance_to(0.05).unwrap();
    assert!(
        events.iter().any(
            |e| matches!(e, CommandEvent::MagicSwordReady { id: eid, source: 0 } if *eid == id)
        )
    );
    let rep = commands.resolve_magic_sword_command(id, &data).unwrap();
    assert_eq!(rep.skill_id, 4901);
    assert_eq!(rep.targets.len(), 2);
    for target in &rep.targets {
        assert!((-131..=-109).contains(&target.hp_change));
    }
    assert_eq!(
        commands
            .battle()
            .actor(0)
            .unwrap()
            .magic_sword_charge
            .unwrap()
            .charge,
        0.0
    );
    assert_eq!(commands.battle().timeline().meter(0).unwrap().ready, 0);
    assert!(commands.find(id).is_err());

    // If charge drops below threshold before root-scan, emit MagicSwordCancelled.
    commands.battle_mut_for_test().timeline_mut().set_progress(
        0,
        super::super::timeline::READY_THRESHOLD,
        0,
        false,
    );
    commands
        .battle_mut_for_test()
        .actor_mut_for_test(0)
        .unwrap()
        .magic_sword_charge
        .as_mut()
        .unwrap()
        .charge = 200.0;
    let id2 = commands.queue_magic_sword(0, &data).unwrap();
    commands
        .battle_mut_for_test()
        .actor_mut_for_test(0)
        .unwrap()
        .magic_sword_charge
        .as_mut()
        .unwrap()
        .charge = 0.0;
    let events = commands.advance_to(0.10).unwrap();
    assert!(events.iter().any(
        |e| matches!(e, CommandEvent::MagicSwordCancelled { id: eid, source: 0 } if *eid == id2)
    ));
    assert!(commands.find(id2).is_err());
}

#[test]
fn pal3_magic_sword_uses_the_captured_slots_but_live_resource_gates() {
    use crate::openpal3::loaders::stats::test_data_with_magic;
    use fileformats::pal3::gdb::MagicDefinition;

    let mut trick = MagicDefinition {
        id: 2221,
        kind: 4,
        target_mode: 2,
        ..Default::default()
    };
    trick.resource_amounts[0] = 100;
    trick.resource_amounts[2] = 100;
    let data = test_data_with_magic(&[trick]);
    let mut battle = battle();
    let source = battle.actor_mut_for_test(0).unwrap();
    source.magic_sword = true;
    source.magic_sword_charge = Some(super::super::sword::MagicSwordCharge {
        charge: 200.,
        ..super::super::sword::MagicSwordCharge::new(2221, 10)
    });
    let mut ally = source.clone();
    ally.vitals.current.hp = 40;
    ally.vitals.current.mp = 10;
    battle.set_actor_for_test(1, Some(ally.clone()));
    battle.set_actor_for_test(3, Some(ally.clone()));
    let mut commands = BattleCommands::new(battle);
    let id = commands.queue_magic_sword(0, &data).unwrap();
    assert!(
        commands
            .advance_to(0.05)
            .unwrap()
            .contains(&CommandEvent::MagicSwordReady { id, source: 0 })
    );

    let battle = commands.battle_mut_for_test();
    battle.actor_mut_for_test(1).unwrap().vitals.removed = true;
    battle.set_actor_for_test(2, Some(ally));
    battle.set_actor_for_test(3, None);
    let report = commands.resolve_magic_sword_command(id, &data).unwrap();
    assert_eq!(
        report
            .targets
            .iter()
            .map(|hit| hit.target)
            .collect::<Vec<_>>(),
        [0, 1]
    );
    for (slot, hp, mp) in [(1, 40, 100), (2, 40, 10)] {
        let vitals = &commands.battle().actor(slot).unwrap().vitals;
        assert_eq!((vitals.current.hp, vitals.current.mp), (hp, mp));
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH for the shipped Magic Sword tricks"]
fn shipped_pal3_magic_sword_2207_and_2210_process_present_ko_allies() {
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
    for trick in [2207, 2210] {
        let mut battle = battle();
        let source = battle.actor_mut_for_test(0).unwrap();
        source.magic_sword = true;
        source.magic_sword_charge = Some(super::super::sword::MagicSwordCharge {
            charge: 200.,
            ..super::super::sword::MagicSwordCharge::new(trick, 10)
        });
        let mut ally = source.clone();
        ally.vitals.current.hp = 0;
        ally.vitals.enabled = false;
        ally.seed_terminal_conditions(false, true);
        ally.poison.active[0] = true;
        let mut hermit = ally.clone();
        hermit.vitals.current.hp = 40;
        hermit.vitals.enabled = true;
        hermit.seed_terminal_conditions(false, false);
        hermit.vitals.invulnerable = true;
        battle.set_actor_for_test(1, Some(ally));
        battle.set_actor_for_test(2, Some(hermit));
        let mut commands = BattleCommands::new(battle);
        let id = commands.queue_magic_sword(0, &data).unwrap();
        commands.advance_to(0.05).unwrap();
        let report = commands.resolve_magic_sword_command(id, &data).unwrap();
        assert_eq!(
            report
                .targets
                .iter()
                .map(|hit| hit.target)
                .collect::<Vec<_>>(),
            [0, 1, 2],
            "trick {trick}"
        );
        let ko = commands.battle().actor(1).unwrap();
        let hermit = commands.battle().actor(2).unwrap();
        assert!(!ko.vitals.enabled && ko.vitals.current.hp == 0);
        assert_eq!(ko.native_condition(25), Some(true));
        assert_eq!(ko.poison.active[0], trick == 2210);
        assert!(hermit.poison.active[0]);
        for condition in [6, 8, 10, 12] {
            assert_eq!(ko.native_condition(condition), Some(trick == 2210));
            assert_eq!(hermit.native_condition(condition), Some(false));
        }
        let cues = commands.battle_mut_for_test().take_packet_audio();
        let expected = if trick == 2207 {
            let clear = ["wd006", "wd006", "wd006", "wd006", "wd006", "wd019"];
            [clear.as_slice(), &clear, &["wd019"]].concat()
        } else {
            vec!["wd021"; 8]
        };
        assert_eq!(
            cues.iter().map(|cue| cue.name.as_str()).collect::<Vec<_>>(),
            expected,
            "trick {trick}"
        );
    }
}

#[test]
fn published_fatal_source_cancels_spell_and_flee_without_preparing_or_redirecting() {
    use fileformats::pal3::gdb::CombinedActionDefinition;
    let data_no_combo = party_spell_data();
    let data = crate::openpal3::loaders::stats::test_data_with_combined_actions(
        party_spell_data(),
        vec![CombinedActionDefinition {
            name: "Combo9001".into(),
            id: 9001,
            roles: [101, 0, 0, 0],
            formations: [1, 0, 0, 0],
            weapons: [0, 0, 0, 0],
            conditions: [-1; 4],
            action: 301,
            target_mode: 2,
            ..Default::default()
        }],
    );

    // 1. Queued Spell whose source drops to HP 0 before advance_spell_preparation
    //    must cancel (not redirect to CombinedReady and not start preparation).
    let mut actors = std::array::from_fn(|_| None);
    let mut caster = battle().actor(0).unwrap().clone();
    caster.role_id = Some(101);
    caster.formation = 1;
    caster.weapon_subtype = 0;
    actors[0] = Some(caster.clone());
    actors[5] = Some(battle().actor(5).unwrap().clone());
    let mut magic = MagicState::default();
    magic.learn(0, 301, &data);
    let mut commands = BattleCommands::new(
        BattleState::new(actors, Opening::PartyReady, 1, 0).with_party_magic(magic),
    );
    commands.set_selection_source(Some(0));
    let spell_id = commands
        .queue_player_spell(0, 301, SpellTargets::Single(5), &data)
        .unwrap();
    commands.set_selection_source(None);
    // Simulate fatal HP drop before normalize_resources clears enabled / ready meter.
    commands
        .battle_mut_for_test()
        .actor_mut_for_test(0)
        .unwrap()
        .vitals
        .current
        .hp = 0;
    let events = commands.advance_to(0.0).unwrap();
    assert_eq!(
        events,
        vec![CommandEvent::SpellCancelled {
            id: spell_id,
            reason: SpellCancelReason::Interrupted,
        }]
    );
    assert!(!commands.battle().timeline().meter(0).unwrap().held());
    assert!(!commands.battle().timeline().meter(0).unwrap().preparing);
    assert!(commands.find(spell_id).is_err());

    // 2. Queued Spell in CastQueued whose source drops to HP 0 cancels instead of SpellReady.
    let mut actors2 = std::array::from_fn(|_| None);
    actors2[0] = Some(caster.clone());
    actors2[5] = Some(battle().actor(5).unwrap().clone());
    let mut magic2 = serde_json::to_value(MagicState::default()).unwrap();
    magic2["learned"][0]["301"] = serde_json::json!({ "level": 3, "uses": 0 });
    let mut commands2 = BattleCommands::new(
        BattleState::new(actors2, Opening::PartyReady, 1, 0)
            .with_party_magic(serde_json::from_value(magic2).unwrap()),
    );
    let cast_id = commands2
        .queue_player_spell(0, 301, SpellTargets::Single(5), &data_no_combo)
        .unwrap();
    // Place cast in a later slot so it enters CastQueued on slot 0..1023 scan before SpellReady.
    commands2.set_command_slot_for_test(cast_id, 2);
    commands2.set_running(true);
    let prep_events = commands2.advance_to(0.0).unwrap();
    assert_eq!(
        prep_events,
        vec![CommandEvent::SpellPreparing {
            id: cast_id,
            source: 0,
            spell_id: 301,
        }]
    );
    commands2
        .battle_mut_for_test()
        .actor_mut_for_test(0)
        .unwrap()
        .vitals
        .current
        .hp = 0;
    let events2 = commands2.advance_to(0.0).unwrap();
    assert_eq!(
        events2,
        vec![CommandEvent::SpellCancelled {
            id: cast_id,
            reason: SpellCancelReason::Interrupted,
        }]
    );
    assert!(commands2.find(cast_id).is_err());

    // 3. Queued Flee whose source drops to HP 0 cancels and releases hold.
    let mut actors3 = std::array::from_fn(|_| None);
    actors3[0] = Some(caster);
    actors3[5] = Some(battle().actor(5).unwrap().clone());
    let mut commands3 = BattleCommands::new(BattleState::new(actors3, Opening::PartyReady, 1, 0));
    commands3.set_selection_source(Some(0));
    let flee_id = commands3.queue_flee(0).unwrap();
    commands3.set_selection_source(None);
    commands3
        .battle_mut_for_test()
        .actor_mut_for_test(0)
        .unwrap()
        .vitals
        .current
        .hp = 0;
    let events3 = commands3.advance_to(0.0).unwrap();
    assert_eq!(
        events3,
        vec![CommandEvent::FleeCancelled {
            id: flee_id,
            source: 0,
        }]
    );
    assert!(!commands3.battle().timeline().meter(0).unwrap().held());
    assert!(!commands3.battle().timeline().meter(0).unwrap().preparing);
    assert!(commands3.find(flee_id).is_err());
}
