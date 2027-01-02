use super::*;
use crate::openpal3::{
    asset_manager::AssetManager,
    combat::{battle::BattleState, magic::SpellTargets, timeline::Opening},
    scene::mechanism_tests::{UnusedFactory, live_admission_host, live_admission_host_with_hp},
};
use std::rc::Rc;

fn ui_frame<R>(manager: &UiManager, body: impl FnOnce(&UiManager) -> R) -> R {
    let mut result = None;
    let frame = manager.update(1. / 60., |_| result = Some(body(manager)));
    drop(frame);
    result.unwrap()
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH for shipped combat animations"]
fn shipped_initial_party_ko_uses_dead_pose_and_stays_revivable() {
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let mut host = live_admission_host_with_hp(assets, 0, 0, 0);
    let actor = host.commands.battle().actor(0).unwrap();
    assert!(!actor.vitals.enabled);
    assert_eq!(actor.vitals.current.hp, 0);
    assert!(!host.commands.ready_actors().any(|slot| slot == 0));
    assert_eq!(
        RoleController::get_role_controller(host.arena.actor(0).unwrap())
            .unwrap()
            .inner::<RoleController>()
            .active_animation_name(),
        "z18",
    );
    let mut spell = fileformats::pal3::gdb::MagicDefinition {
        id: 318,
        kind: 3,
        target_mode: 1,
        usable_by: [true; 5],
        elements: [true, false, false, false, false],
        prerequisite: -1,
        ..Default::default()
    };
    spell.conditions[24] = 2;
    spell.resource_amounts[0] = 25;
    let data = crate::openpal3::loaders::stats::test_data_with_magic(&[spell]);
    let mut magic = crate::openpal3::states::magic::MagicState::default();
    assert!(magic.learn(4, 318, &data));
    let battle = host.commands.battle_mut_for_test();
    *battle = BattleState::new(
        std::array::from_fn(|slot| battle.actor(slot).cloned()),
        Opening::Normal,
        1,
        0,
    )
    .with_party_magic(magic);
    host.commands
        .battle_mut_for_test()
        .resolve_player_spell(4, 318, SpellTargets::Single(0), [true; ACTOR_SLOTS], &data)
        .unwrap();
    assert!(host.commands.battle().actor(0).unwrap().vitals.enabled);
    assert!(host.commands.battle().actor(0).unwrap().vitals.current.hp > 0);
    host.advance(0.).unwrap();
    assert_eq!(
        RoleController::get_role_controller(host.arena.actor(0).unwrap())
            .unwrap()
            .inner::<RoleController>()
            .active_animation_name(),
        "z17",
    );
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH for shipped combat animations"]
fn shipped_enemy_escape_finishes_before_victory_during_a_party_attack() {
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let mut host = Box::new(live_admission_host(assets, 5, 1));
    let battle = host.commands.battle_mut_for_test();
    battle.actor_mut_for_test(5).unwrap().turn_escape_chance = 100;
    let other = battle.actor_mut_for_test(10).unwrap();
    other.vitals.enabled = false;
    other.vitals.removed = true;
    host.arena.actor(10).unwrap().set_visible(false);

    host.queue_attack_command(0, 5).unwrap();
    let enemy = host.arena.actor(5).unwrap();
    let start = enemy.transform().borrow().position();
    let mut terminal = BattleTerminal::new(Default::default());
    let mut overlapped = false;
    let mut moved = false;
    let mut departed = false;
    for _ in 0..600 {
        host.advance_trial(1. / 60., &mut terminal).unwrap();
        assert!(host.blocked().is_none(), "{:?}", host.blocked());
        let battle = host.commands.battle();
        if battle.actor(5).unwrap().escaped {
            assert!(!host.commands.ready_actors().any(|slot| slot == 5));
            assert!(battle.actor(5).unwrap().death_credit.is_none());
            let marker_visible = host
                .ui
                .timeline
                .markers(battle, [false; ACTOR_SLOTS], 0.)
                .iter()
                .any(|marker| marker.slot == 5);
            assert_eq!(marker_visible, enemy.visible());
            if enemy.visible() {
                overlapped |= host.melees[0].is_some();
                assert_eq!(terminal.phase(), TerminalPhase::Fighting);
                moved |= super::super::movement::length(radiance::math::Vec3::sub(
                    &enemy.transform().borrow().position(),
                    &start,
                )) > 2.;
            } else {
                departed = true;
            }
        }
        if terminal.phase() == TerminalPhase::Victory {
            break;
        }
        host.arena.scene.update(1. / 60.);
    }
    assert!(overlapped && moved && departed);
    assert_eq!(terminal.phase(), TerminalPhase::Victory);
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH for shipped melee animations"]
fn shipped_overlapping_melees_keep_a_surviving_enemy_visible_and_return_it_to_rest() {
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for (order, delay) in [
        ([0, 5], 0),
        ([5, 0], 0),
        ([0, 5], 10),
        ([5, 0], 10),
        ([0, 5], 28),
        ([5, 0], 28),
    ] {
        let mut host = Box::new(live_admission_host(assets.clone(), 0, 0));
        host.commands.set_running(true);
        for (index, slot) in order.into_iter().enumerate() {
            host.turns_allowed = true;
            host.commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(slot, super::super::timeline::READY_THRESHOLD, 0, false);
            host.queue_attack_command(slot, if slot == 0 { 5 } else { 0 })
                .unwrap();
            host.turns_allowed = false;
            if index == 0 {
                for _ in 0..delay {
                    host.advance(1. / 60.).unwrap();
                    host.arena.scene.update(1. / 60.);
                }
            }
        }
        let mut overlapped = false;
        let mut completed = [false; ACTOR_SLOTS];
        for _ in 0..600 {
            let report = host.advance(1. / 60.).unwrap();
            assert!(
                host.blocked().is_none(),
                "{order:?}/{delay}: {:?}",
                host.blocked()
            );
            overlapped |= host.melees[0].is_some() && host.melees[5].is_some();
            for (slot, step) in report.melees {
                completed[slot] |= step.finished;
            }
            assert!(host.arena.actor(5).unwrap().visible(), "{order:?}/{delay}");
            if completed[0] && completed[5] {
                break;
            }
            host.arena.scene.update(1. / 60.);
        }
        assert!(
            overlapped && completed[0] && completed[5],
            "{order:?}/{delay}"
        );
        assert!(host.arena.actor_at_rest(5).unwrap(), "{order:?}/{delay}");
        host.arena.scene.unload();
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH for shipped melee animations"]
fn shipped_surprised_actor_returns_from_melee_facing_the_opponent() {
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for (opening, source, target, expected_yaw) in [
        (Opening::PartyReady, 5, 0, -135.),
        (Opening::EnemiesReady, 0, 5, 45.),
    ] {
        let mut host = Box::new(live_admission_host(assets.clone(), source, 0));
        let actors = std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
        host.commands = BattleCommands::new(BattleState::new(actors, opening, 1, 0));
        host.commands.set_running(true);
        for slot in 0..ACTOR_SLOTS {
            let progress = if slot == source {
                super::super::timeline::READY_THRESHOLD
            } else {
                0
            };
            host.commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(slot, progress, 0, false);
        }
        let entity = host.arena.actor(source).unwrap();
        apply_heading(
            &mut entity.transform().borrow_mut(),
            super::super::arena::spawn_yaw(source, opening),
        );
        host.queue_attack_command(source, target).unwrap();
        let mut finished = false;
        for _ in 0..600 {
            let report = host.advance(1. / 60.).unwrap();
            assert!(
                host.blocked().is_none(),
                "{opening:?}: {:?}",
                host.blocked()
            );
            if report
                .melees
                .iter()
                .any(|(slot, step)| *slot == source && step.finished)
            {
                finished = true;
                break;
            }
            host.arena.scene.update(1. / 60.);
        }
        assert!(
            finished && host.arena.actor_at_rest(source).unwrap(),
            "{opening:?}"
        );
        let matrix = *entity.transform().borrow().matrix().floats();
        let yaw = matrix[0][2].atan2(matrix[2][2]).to_degrees();
        assert!((yaw - expected_yaw).abs() < 0.01, "{opening:?}: {yaw}");
        host.arena.scene.unload();
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH for shipped melee animations"]
fn shipped_ready_enemy_attacks_before_the_party_leaves_its_rest_position() {
    use super::super::{battle::AttackOutcome, timeline::READY_THRESHOLD};

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let mut host = Box::new(live_admission_host(assets.clone(), 0, 0));
    host.enable_trial_casting(&assets).unwrap();
    let battle = host.commands.battle_mut_for_test();
    for slot in [4, 10] {
        let actor = battle.actor_mut_for_test(slot).unwrap();
        actor.vitals.enabled = false;
        actor.vitals.removed = true;
    }
    battle.timeline_mut().set_progress(5, 0, 0, false);
    host.queue_attack_command(0, 5).unwrap();
    let mut terminal = BattleTerminal::new(Default::default());
    // Let the party enqueue its approach, but make the enemy ready before
    // the frame that actually moves the target out of rest range.
    host.advance_trial(1. / 60., &mut terminal).unwrap();
    host.arena.scene.update(1. / 60.);
    assert!(host.melees[0].is_some());
    assert!(host.arena.actor_at_rest(0).unwrap());
    host.commands
        .battle_mut_for_test()
        .timeline_mut()
        .set_progress(5, READY_THRESHOLD, 0, false);
    let mut overlapped = false;
    let mut missed = false;
    for _ in 0..180 {
        let step = host.advance_trial(1. / 60., &mut terminal).unwrap();
        overlapped |= host.melees[0].is_some() && host.melees[5].is_some();
        missed |= step.melees.iter().any(|(slot, melee)| {
            *slot == 5
                && melee.hits.iter().any(|hit| {
                    hit.outcome == AttackOutcome::Miss && !host.arena.actor_at_rest(0).unwrap()
                })
        });
        if missed {
            break;
        }
        host.arena.scene.update(1. / 60.);
    }
    assert!(
        overlapped,
        "a ready enemy should attack during party travel"
    );
    assert!(missed, "the attack should miss the displaced party member");
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH for shipped melee animations"]
fn shipped_melee_checks_both_sides_rest_distance_at_the_hit_marker() {
    use super::super::battle::AttackOutcome;

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for (source, target) in [(0, 5), (5, 0)] {
        for offset in [13., 13.25] {
            let mut host = Box::new(live_admission_host(assets.clone(), source, 0));
            let hp = host
                .commands
                .battle()
                .actor(target)
                .unwrap()
                .vitals
                .current
                .hp;
            let rest = host.arena.rest_positions[target].unwrap();
            let entity = host.arena.actor(target).unwrap();
            // Start on the opposite side of the cutoff so queue-time checks fail.
            let before = if offset == 13. { 25. } else { 0. };
            entity.transform().borrow_mut().set_position(&Vec3::new(
                rest.x,
                rest.y + before,
                rest.z,
            ));
            host.queue_attack_command(source, target).unwrap();
            host.turns_allowed = false;
            let mut resolved = false;
            for frame in 0..600 {
                if frame == 5 {
                    entity.transform().borrow_mut().set_position(&Vec3::new(
                        rest.x,
                        rest.y + offset,
                        rest.z,
                    ));
                }
                let report = host.advance(1. / 60.).unwrap();
                if let Some(hit) = report.melees.iter().flat_map(|(_, step)| &step.hits).next() {
                    assert!(frame >= 5);
                    let current_hp = host
                        .commands
                        .battle()
                        .actor(target)
                        .unwrap()
                        .vitals
                        .current
                        .hp;
                    if offset == 13. {
                        assert_eq!(hit.outcome, AttackOutcome::Hit);
                        assert_eq!(hit.recipient, Some(target));
                        assert!(current_hp < hp);
                    } else {
                        assert_eq!(hit.outcome, AttackOutcome::Miss);
                        assert_eq!(hit.recipient, None);
                        assert!(!hit.evaded);
                        assert_eq!(current_hp, hp);
                        assert!(host.actor_tasks[target].is_idle());
                        if !host.feedback_draws.iter().any(|draw| draw.text == "MISS") {
                            host.advance(1. / 60.).unwrap();
                        }
                        assert!(
                            host.feedback_draws
                                .iter()
                                .any(|draw| draw.slot == target && draw.text == "MISS")
                        );
                    }
                    resolved = true;
                    break;
                }
                host.arena.scene.update(1. / 60.);
            }
            assert!(resolved, "missing hit callback for {source} -> {target}");
            host.arena.scene.unload();
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH for shipped melee and death animations"]
fn shipped_normalized_death_during_overlapping_melees_retires_only_the_dying_source() {
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let mut host = Box::new(live_admission_host(assets, 0, 0));
    host.commands.set_running(true);
    for (source, target) in [(0, 10), (5, 0)] {
        host.commands
            .battle_mut_for_test()
            .timeline_mut()
            .set_progress(source, super::super::timeline::READY_THRESHOLD, 0, false);
        host.queue_attack_command(source, target).unwrap();
    }
    host.turns_allowed = false;
    host.advance(1. / 60.).unwrap();
    assert!(host.melees[0].is_some() && host.melees[5].is_some());

    // Model an earlier callback's fatal hit and a normalization pass before
    // the hit notification is delivered to the enemy's action owner.
    host.commands
        .battle_mut_for_test()
        .mutate_hp_for_test(5, -10000);
    assert!(host.commands.normalize_resources()[5]);
    let mut released = false;
    let mut hidden = false;
    let mut party_hit = false;
    for _ in 0..600 {
        let report = host.advance(1. / 60.).unwrap();
        assert!(host.blocked().is_none(), "{:?}", host.blocked());
        for (slot, step) in report.melees {
            if slot == 5 {
                released |= step.released_reaction == Some(5);
                assert!(step.hits.is_empty());
            } else if slot == 0 {
                party_hit |= step.hits.iter().any(|hit| hit.recipient == Some(10));
            }
        }
        hidden |= report
            .reactions
            .iter()
            .any(|(slot, step)| *slot == 5 && step.hidden);
        if hidden && party_hit && host.melees[0].is_none() {
            break;
        }
        host.arena.scene.update(1. / 60.);
    }
    assert!(released && hidden && party_hit);
    assert!(!host.arena.actor(5).unwrap().visible());
    assert!(host.arena.actor(10).unwrap().visible());
    host.arena.scene.unload();
}

fn casting_host(assets: Rc<AssetManager>, source: usize) -> Box<BattlePresentationHost> {
    let mut host = Box::new(live_admission_host(assets.clone(), source, 0));
    let actors = std::array::from_fn(|slot| {
        host.commands
            .battle()
            .actor(slot)
            .cloned()
            .map(|mut actor| {
                actor.attributes.mp = 10000;
                actor.vitals.maximum.mp = 10000;
                actor.vitals.current.mp = 10000;
                actor
            })
    });
    host.commands = BattleCommands::new(BattleState::new(actors, Opening::EnemiesReady, 1, 0));
    host.commands.set_running(true);
    host.enable_trial_casting(&assets).unwrap();
    host
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires original assets via PAL3A_ASSET_PATH"]
fn shipped_pal3a_spell_and_skill_stages_load_with_remaining_layers() {
    let assets = AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    );
    let links = assets.combat_effect_links();
    let mut effects = EffectRuntime::new(
        assets.combat_effect_catalog(),
        assets.vfs_rc(),
        assets.component_factory(),
        0.0,
    )
    .unwrap();
    let camera = radiance::scene::Camera::new();
    let projection =
        super::super::quad_projection::QuadProjection::perspective(50., 800, 600, 1., 1000., 0)
            .unwrap();
    let context = super::super::quad_material::QuadRenderContext::frame_baseline(
        radiance::rendering::MipmapMode::Disabled,
    );
    let mut time = 0.0;
    // Warm Mist and Spirit Formation include S-Particle objects (also nested);
    // Tiger Strike needs an authored BMP texture.
    for action in [302, 4102, 4201] {
        for stage in links.get(action).unwrap().stages {
            if stage.effect_id >= 0 {
                assert!(
                    effects
                        .spawn_effect_at(stage.effect_id, [0.0; 3])
                        .unwrap()
                        .is_some(),
                    "action {action}, visual stage {} was dropped",
                    stage.effect_id
                );
                let produced_draws = (0..120).any(|_| {
                    time += 1. / 60.;
                    effects.world.advance_to(time).unwrap();
                    !effects
                        .world
                        .prepare_quads(&effects.quad_textures, &camera, &projection, context)
                        .unwrap()
                        .is_empty()
                });
                assert!(
                    produced_draws,
                    "stage {} produced no draws",
                    stage.effect_id
                );
                effects.world.clear();
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_MELEE_ROOT_COMPLETION_ORACLE; actual models and native-art UI"]
fn shipped_melee_return_releases_tasks_then_retires_group_and_root_in_separate_phases() {
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_MELEE_ROOT_COMPLETION_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        match slot {
            0 => "101",
            4 => "102",
            _ => "B06",
        }
        .to_owned()
    });
    for case in native["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|case| case["reaction"] == false)
    {
        let source = case["source"].as_u64().unwrap() as usize;
        let mut host = live_admission_host(assets.clone(), source, 0);
        let actors = std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
        host.commands = BattleCommands::new(BattleState::new(
            actors,
            if source < 5 {
                Opening::PartyReady
            } else {
                Opening::EnemiesReady
            },
            1,
            0,
        ));
        host.commands.set_running(true);
        for slot in 0..ACTOR_SLOTS {
            if slot != source {
                host.commands
                    .battle_mut_for_test()
                    .timeline_mut()
                    .set_progress(slot, 0, 0, false);
            }
        }
        host.set_ui_skin(skin.clone(), &models).unwrap();
        let id = host
            .queue_attack_command(source, if source < 5 { 5 } else { 0 })
            .unwrap();
        host.commands
            .set_command_slot_for_test(id, case["command_slot"].as_u64().unwrap() as usize);
        let ui_manager = crate::test_imgui::ui_manager();
        let context = ui_manager.imgui_context();
        context.context_mut().set_ini_filename(None);
        context.context_mut().fonts().build_rgba32_texture();
        let mut phase = None;
        let mut rng = None;
        let mut complete = false;
        for _ in 0..1200 {
            let step = host.advance(1. / 60.).unwrap();
            if phase.is_none()
                && host.melees[source]
                    .as_ref()
                    .and_then(|melee| melee.completion_state_for_test())
                    .is_some()
            {
                phase = Some(0);
                rng = Some(*host.commands.battle().rng());
            }
            if let Some(frame) = phase {
                let expected = &case["frames"][frame]["actor"];
                let (owned, tasks) = host.melees[source]
                    .as_ref()
                    .and_then(|melee| melee.completion_state_for_test())
                    .unwrap_or_else(|| {
                        (
                            host.actor_tasks[source].owner().is_some(),
                            host.actor_tasks[source].tasks().len(),
                        )
                    });
                assert_eq!(
                    owned,
                    expected["actor_owned"].as_bool().unwrap(),
                    "{source}/{frame}"
                );
                assert_eq!(
                    tasks as u64,
                    expected["actor_tasks"].as_u64().unwrap(),
                    "{source}/{frame}"
                );
                assert_eq!(
                    host.commands.melee_presentation_slots(id).is_ok(),
                    expected["command_active"].as_bool().unwrap(),
                    "{source}/{frame}"
                );
                assert_eq!(
                    host.commands
                        .battle()
                        .timeline()
                        .meter(source)
                        .unwrap()
                        .held(),
                    expected["held"].as_bool().unwrap(),
                    "{source}/{frame}"
                );
                assert_eq!(
                    step.melees
                        .iter()
                        .any(|(slot, step)| *slot == source && step.finished),
                    frame == 2
                );
                for size in [[800., 600.], [1200., 600.], [600., 800.], [1280., 960.]] {
                    context.context_mut().io_mut().display_size = size;
                    ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                    context.context_mut().render();
                    assert_ne!(host.ui.selected_source(), Some(source));
                    assert!(host.ui.take_pending().is_none());
                    assert_eq!(*host.commands.battle().rng(), rng.unwrap());
                }
                if frame == 3 {
                    complete = true;
                    break;
                }
                phase = Some(frame + 1);
            }
            host.arena.scene.update(1. / 60.);
        }
        assert!(complete, "{source}: never reached root retirement");
        host.arena.scene.unload();
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_MELEE_FATAL_ROOT_ORACLE; controlled fatal damage with actual models/native-art UI"]
fn shipped_fatal_melee_releases_reaction_before_group_and_root_retirement() {
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_MELEE_FATAL_ROOT_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        match slot {
            0 => "101",
            4 => "102",
            _ => "B06",
        }
        .to_owned()
    });
    for case in native["cases"].as_array().unwrap() {
        let source = case["source"].as_u64().unwrap() as usize;
        let mut host = live_admission_host(assets.clone(), source, 0);
        let actors = std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
        host.commands = BattleCommands::new(BattleState::new(
            actors,
            if source < 5 {
                Opening::PartyReady
            } else {
                Opening::EnemiesReady
            },
            1,
            0,
        ));
        host.commands.set_running(true);
        for slot in 0..ACTOR_SLOTS {
            if slot != source {
                host.commands
                    .battle_mut_for_test()
                    .timeline_mut()
                    .set_progress(slot, 0, 0, false);
            }
        }
        host.set_ui_skin(skin.clone(), &models).unwrap();
        let id = host
            .queue_attack_command(source, if source < 5 { 5 } else { 0 })
            .unwrap();
        host.commands
            .set_command_slot_for_test(id, case["command_slot"].as_u64().unwrap() as usize);
        host.advance(0.).unwrap();
        assert!(host.melees[source].is_some());
        host.commands
            .battle_mut_for_test()
            .mutate_hp_for_test(source, -10000);
        host.receive_damage(source).unwrap();
        let rng = *host.commands.battle().rng();
        let ui_manager = crate::test_imgui::ui_manager();
        let context = ui_manager.imgui_context();
        context.context_mut().set_ini_filename(None);
        context.context_mut().fonts().build_rgba32_texture();
        for frame in 1..4 {
            let report = host.advance(1. / 60.).unwrap();
            let expected = &case["frames"][frame]["groups"];
            assert!(host.blocked().is_none(), "{source}/{frame}");
            assert!(report.melees.iter().all(|(_, step)| step.hits.is_empty()));
            assert_eq!(
                host.commands.melee_presentation_slots(id).is_ok(),
                expected["command_active"].as_bool().unwrap(),
                "{source}/{frame}"
            );
            assert_eq!(
                host.commands
                    .battle()
                    .timeline()
                    .meter(source)
                    .unwrap()
                    .held(),
                expected["held"].as_bool().unwrap(),
                "{source}/{frame}"
            );
            assert_eq!(host.melees[source].is_some(), frame == 1);
            assert_eq!(host.actor_tasks[source].owner(), None);
            assert!(!host.actor_tasks[source].is_idle());
            assert!(report.reactions.iter().any(|(slot, _)| *slot == source));
            assert_eq!(
                report.melees.iter().any(|(slot, step)| {
                    *slot == source && step.released_reaction == Some(source)
                }),
                frame == 1
            );
            assert_eq!(
                report
                    .melees
                    .iter()
                    .any(|(slot, step)| *slot == source && step.finished),
                frame == 2
            );
            for size in [[800., 600.], [1200., 600.], [600., 800.], [1280., 960.]] {
                context.context_mut().io_mut().display_size = size;
                ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                context.context_mut().render();
                assert_ne!(host.ui.selected_source(), Some(source));
                assert!(host.ui.take_pending().is_none());
            }
            assert_eq!(*host.commands.battle().rng(), rng);
            host.arena.scene.update(1. / 60.);
        }
        host.arena.scene.unload();
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; fatal UI notification with owned actor models"]
fn shipped_fatal_selected_source_retires_ui_before_reselection() {
    use crate::openpal3::states::magic::MagicState;
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        match slot {
            0 => "101",
            4 => "102",
            _ => "B06",
        }
        .to_owned()
    });
    for source in [0, 4] {
        for phase in ["wheel", "list", "attack", "spell"] {
            for kind in ["fatal-source", "nonfatal-source", "fatal-other"] {
                let mut host = casting_host(assets.clone(), source);
                host.time = 0.;
                let other = if source == 0 { 4 } else { 0 };
                let actors = std::array::from_fn(|slot| {
                    host.commands
                        .battle()
                        .actor(slot)
                        .cloned()
                        .map(|mut actor| {
                            if slot < 5 {
                                actor.vitals.current.hp = 100;
                                actor.vitals.maximum.hp = 100;
                            }
                            actor
                        })
                });
                let mut magic = MagicState::default();
                assert!(magic.learn(source as i32, 301, &assets.stats_data()));
                host.commands = BattleCommands::new(
                    BattleState::new(actors, Opening::PartyReady, 6, 0).with_party_magic(magic),
                );
                host.commands.set_running(true);
                host.enable_trial_casting(&assets).unwrap();
                host.set_ui_skin(skin.clone(), &models).unwrap();
                assert!(host.select_source(source));
                if matches!(phase, "list" | "spell") {
                    assert!(host.ui.open_spells(&host.commands));
                    if phase == "spell" {
                        assert!(host.ui.begin_spell(&host.commands, 301));
                    }
                } else if phase == "attack" {
                    assert!(host.ui.begin_attack(&host.commands));
                }
                let victim = if kind == "fatal-other" { other } else { source };
                host.commands
                    .battle_mut_for_test()
                    .mutate_hp_for_test(victim, if kind == "nonfatal-source" { -10 } else { -200 });
                host.apply_death_presentations().unwrap();
                let magic = host.commands.battle().party_magic().unwrap().clone();
                let rng = *host.commands.battle().rng();
                let ui_manager = crate::test_imgui::ui_manager();
                let context = ui_manager.imgui_context();
                context.context_mut().set_ini_filename(None);
                context.context_mut().io_mut().display_size = [800., 600.];
                context.context_mut().io_mut().delta_time = 0.016;
                context.context_mut().fonts().build_rgba32_texture();
                let updates = if matches!(phase, "list" | "attack") {
                    2
                } else {
                    1
                };
                for update in 0..updates {
                    assert!(host.advance(0.).unwrap().ui_command.is_none());
                    ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                    context.context_mut().render();
                    if kind == "fatal-source" {
                        assert_eq!(
                            host.commands.battle().timeline().paused(),
                            update + 1 < updates,
                        );
                        assert_eq!(
                            host.ui.selected_scene_labels(&host.commands),
                            [false; ACTOR_SLOTS]
                        );
                        assert_eq!(
                            host.ui.selected_source(),
                            (update + 1 < updates).then_some(source)
                        );
                        assert!(host.queued[source].is_none());
                        assert!(host.casts[source].is_none());
                        assert!(
                            !host
                                .commands
                                .battle()
                                .timeline()
                                .meter(source)
                                .unwrap()
                                .held()
                        );
                        assert!(!host.select_defend());
                        if host.ui.is_open() {
                            host.ui.notify_death(source);
                        }
                    } else {
                        assert_eq!(host.ui.selected_source(), Some(source));
                    }
                }
                if kind == "fatal-source" {
                    assert!(host.advance(0.).unwrap().ui_command.is_none());
                    assert_eq!(host.ui.selected_source(), Some(other));
                }
                assert!(host.blocked().is_none());
                assert_eq!(host.commands.battle().party_magic().unwrap(), &magic);
                assert_eq!(*host.commands.battle().rng(), rng);
                assert_eq!(
                    host.commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .current
                        .mp,
                    10000
                );
                host.arena.scene.unload();
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_SELECTED_REACTION_COMMAND_ORACLE; no GPU"]
fn shipped_selected_reaction_commands_preserve_tasks_and_admit_spells() {
    check_shipped_selected_reaction_commands("PAL3_SELECTED_REACTION_COMMAND_ORACLE", 56, None);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH, published-spell MP and party-casting oracles; no GPU"]
fn shipped_published_spells_preserve_preparation_after_mp_loss() {
    let callbacks: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_PARTY_CASTING_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    check_shipped_selected_reaction_commands(
        "PAL3_PUBLISHED_SPELL_MP_ORACLE",
        32,
        Some(&callbacks),
    );
}

fn check_shipped_selected_reaction_commands(
    variable: &str,
    expected_runs: usize,
    mp_callbacks: Option<&serde_json::Value>,
) {
    use crate::openpal3::states::magic::MagicState;
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let native: serde_json::Value =
        serde_json::from_slice(&std::fs::read(std::env::var(variable).unwrap()).unwrap()).unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        match slot {
            0 => "101",
            4 => "102",
            _ => "B06",
        }
        .to_owned()
    });
    let mut checked = 0;
    let mut compared_frames = 0;
    for size in [[800., 600.], [1200., 700.]] {
        let scale = (size[0] / 800.0_f32).min(size[1] / 600.);
        let canvas = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
        let origin = [
            (canvas[0] + 10. * scale).floor(),
            (canvas[1] + 225. * scale).floor(),
        ];
        for case in native["cases"].as_array().unwrap() {
            let source = case["source"].as_u64().unwrap() as usize;
            let spell = case["spell"].as_u64().map(|id| id as u32);
            let notice = case["notice"] == true || case["reaction"] == true;
            let victim_selected = case["victim_selected"] != false;
            let mut host = casting_host(assets.clone(), source);
            host.time = 0.;
            let actors = std::array::from_fn(|slot| {
                host.commands
                    .battle()
                    .actor(slot)
                    .cloned()
                    .map(|mut actor| {
                        if slot < 5 {
                            actor.vitals.current.hp = 100;
                            actor.vitals.maximum.hp = 100;
                        } else {
                            actor.vitals.current.hp = if slot == 5 { 50 } else { 100 };
                            actor.vitals.maximum.hp = 100;
                        }
                        // The native fixture leaves enemy meter rates zero.
                        actor.attributes.speed = if slot < 5 { 20 } else { -4 };
                        actor
                    })
            });
            let mut battle = BattleState::new(actors, Opening::PartyReady, 6, 0);
            if let Some(spell) = spell {
                let mut magic = MagicState::default();
                assert!(magic.learn(source as i32, spell, &assets.stats_data()));
                let mut value = serde_json::to_value(magic).unwrap();
                value["learned"][source][spell.to_string()]["level"] = case["rank"].clone();
                battle = battle.with_party_magic(serde_json::from_value(value).unwrap());
            }
            if case["other_ready"] == false {
                battle.timeline_mut().set_progress(4 - source, 0, 0, false);
            }
            host.commands = BattleCommands::new(battle);
            host.commands.set_running(true);
            host.enable_trial_casting(&assets).unwrap();
            host.set_ui_skin(skin.clone(), &models).unwrap();
            assert!(host.select_source(source));
            let ui_manager = crate::test_imgui::ui_manager();
            let context = ui_manager.imgui_context();
            context.context_mut().set_ini_filename(None);
            context.context_mut().io_mut().display_size = size;
            context.context_mut().io_mut().delta_time = 0.016;
            context
                .context_mut()
                .io_mut()
                .config_input_trickle_event_queue = false;
            context.context_mut().fonts().build_rgba32_texture();
            if spell.is_some() {
                // The original fixture supplies the remembered Wind tab.
                assert!(host.ui.open_spells(&host.commands));
                context
                    .context_mut()
                    .io_mut()
                    .add_mouse_pos_event([canvas[0] + 154. * scale, canvas[1] + 321. * scale]);
                for index in 0..13 {
                    context
                        .context_mut()
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Left, index == 1 || index == 2);
                    ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                    context.context_mut().render();
                }
                host.ui.cancel();
                assert!(host.select_source(source));
                host.ui.take_audio();
            }
            let rng = *host.commands.battle().rng();
            let magic = host.commands.battle().party_magic().cloned();
            let mut admitted = Vec::new();
            for (index, frame) in case["steps"].as_array().unwrap().iter().enumerate() {
                if let Some(change) = frame["hp_change"].as_object() {
                    let victim = change["slot"].as_u64().unwrap() as usize;
                    host.commands
                        .battle_mut_for_test()
                        .mutate_hp_for_test(victim, -10);
                    if notice {
                        host.receive_damage(victim).unwrap();
                    }
                }
                if let Some(change) = frame["mp_change"].as_object() {
                    let victim = change["slot"].as_u64().unwrap() as usize;
                    host.commands
                        .battle_mut_for_test()
                        .actor_mut_for_test(victim)
                        .unwrap()
                        .vitals
                        .current
                        .mp = change["amount"].as_i64().unwrap() as i32;
                    assert_eq!(
                        host.commands.validate_player_spell_command(
                            source,
                            spell.unwrap(),
                            SpellTargets::Single(5),
                            &assets.stats_data(),
                        ),
                        Err(CommandError::Spell(
                            super::super::magic::SpellError::InsufficientMp,
                        )),
                        "fresh commands must still require affordable MP",
                    );
                }
                let step = host.advance(0.).unwrap();
                if let Some(result) = step.ui_command {
                    let id = result.unwrap_or_else(|error| {
                        panic!(
                            "source{source} spell{spell:?} {} notice{} selected{} rank{} frame{index}: {error:?}",
                            case["phase"], case["notice"], case["victim_selected"], case["rank"],
                        )
                    });
                    assert_eq!(index, case["published"].as_u64().unwrap() as usize + 1);
                    if let Some(spell) = spell {
                        assert_eq!(host.commands.spell_action(id).unwrap(), (source, spell));
                    }
                    assert_eq!(
                        host.commands.command_targets(id).unwrap(),
                        std::array::from_fn(|slot| slot == 5),
                    );
                    admitted.push(id);
                }
                let point = frame["mouse"].as_array().unwrap();
                let position = if point[0].as_f64().unwrap() > 300. {
                    // The native hit provider supplies no scene hits.
                    [size[0] - 1., 100.]
                } else {
                    [
                        origin[0] + point[0].as_f64().unwrap() as f32 * scale,
                        origin[1] + point[1].as_f64().unwrap() as f32 * scale,
                    ]
                };
                assert!(
                    point[0].as_f64().unwrap() < 300.
                        || !host
                            .arena
                            .target_hits(size, position)
                            .into_iter()
                            .any(|hit| hit)
                );
                context.context_mut().io_mut().add_mouse_pos_event(position);
                context
                    .context_mut()
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, frame["down"] == true);
                ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                let mut raw_context = context.context_mut();
                let draw = raw_context.render();
                assert!(draw.total_vtx_count > 0);
                let expected = &frame["after_selector"];
                assert_eq!(
                    host.ui.selected_source(),
                    expected["source"]
                        .as_i64()
                        .and_then(|slot| usize::try_from(slot).ok()),
                    "source{source} spell{spell:?} {} notice{} selected{} rank{} frame{index}",
                    case["phase"],
                    case["notice"],
                    case["victim_selected"],
                    case["rank"],
                );
                assert_eq!(
                    host.ui.selected_scene_labels(&host.commands),
                    std::array::from_fn(|slot| expected["labels"][slot] == 1),
                    "labels source{source} spell{spell:?} frame{index}",
                );
                let audio = host.ui.take_audio();
                let mut expected_audio = Vec::new();
                if index == 0 {
                    expected_audio.push("wa003");
                }
                expected_audio.extend(
                    frame["events"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|event| event["kind"] == "sound")
                        .map(|event| event["name"].as_str().unwrap()),
                );
                assert_eq!(
                    audio
                        .iter()
                        .map(|cue| cue.name.as_str())
                        .collect::<Vec<_>>(),
                    expected_audio,
                    "source{source} spell{spell:?} frame{index}",
                );
                compared_frames += 1;
            }
            assert_eq!(admitted.len(), 1);
            assert!(host.blocked().is_none());
            if spell.is_some() {
                assert_eq!(
                    host.commands
                        .battle()
                        .timeline()
                        .meter(source)
                        .unwrap()
                        .preparing,
                    case["rank"] == 0,
                );
                assert_eq!(host.casts[source].is_some(), case["rank"] == 3);
                assert_eq!(host.commands.battle().party_magic(), magic.as_ref());
            } else {
                assert!(host.melees[source].is_some());
            }
            if notice && victim_selected {
                let role =
                    RoleController::get_role_controller(host.arena.actor(source).unwrap()).unwrap();
                assert_eq!(
                    role.inner::<RoleController>().active_animation_name(),
                    "z05"
                );
                if spell.is_some() && case["rank"] == 0 {
                    for _ in 0..8 {
                        host.arena.actor(source).unwrap().update(10.);
                        host.arena.actor(source).unwrap().update(0.);
                        host.advance(0.).unwrap();
                    }
                    assert!(host.actor_tasks[source].is_idle());
                    assert!(
                        host.commands
                            .battle()
                            .timeline()
                            .meter(source)
                            .unwrap()
                            .preparing
                    );
                    assert_eq!(
                        role.inner::<RoleController>().active_animation_name(),
                        "z061"
                    );
                }
            }
            assert_eq!(*host.commands.battle().rng(), rng);
            assert_eq!(
                host.commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .current
                    .mp,
                if case["empty_mp"] == true { 0 } else { 10000 },
            );
            if case["empty_mp"] == true {
                use super::super::timeline::READY_THRESHOLD;
                let native = mp_callbacks.unwrap()["effects"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|callback| {
                        callback["source"] == source
                            && callback["elapsed"] == 0.
                            && callback["idle"] == true
                            && callback["valid_group"] == true
                            && callback["enabled"] == true
                            && callback["affordable"] == false
                            && callback["aborted"] == false
                    })
                    .unwrap();
                let before = host.commands.battle().actor(5).unwrap().vitals.current.hp;
                host.cancel_selection();
                host.commands
                    .battle_mut_for_test()
                    .timeline_mut()
                    .set_progress(4 - source, 0, 0, false);
                // This composes owned bodies with a supplied preparation threshold,
                // not the original full UI/manager/model/effect clock.
                host.commands
                    .battle_mut_for_test()
                    .timeline_mut()
                    .set_progress(source, 0, READY_THRESHOLD, true);
                let mut effects = 0;
                let mut animated = false;
                let mut callback_ended = false;
                for _ in 0..900 {
                    let step = host.advance(1. / 60.).unwrap();
                    assert!(step.ui_command.is_none());
                    for (slot, cast) in step.casts {
                        assert_eq!(slot, source);
                        animated |= cast.animation_started;
                        if let Some(callback) = cast.callback {
                            callback_ended |= callback.presentation.ended;
                            effects += usize::from(callback.effect.is_some());
                            assert!(!callback.presentation.start_animation);
                            assert!(!callback.presentation.first_visual);
                            assert!(!callback.presentation.second_visual);
                        }
                    }
                    host.arena.scene.update(1. / 60.);
                    if callback_ended && !host.has_pending_presentations() {
                        break;
                    }
                }
                assert!(
                    !animated && callback_ended && !host.has_pending_presentations(),
                    "source{source} reaction{notice} other{} animated{animated} effects{effects} callback{callback_ended} blocked{:?} queued{:?} casts{:?} tasks{:?} meter{:?}",
                    case["other_ready"],
                    host.blocked(),
                    host.queued,
                    host.casts.each_ref().map(Option::is_some),
                    host.actor_tasks.each_ref().map(|tasks| tasks.is_idle()),
                    host.commands.battle().timeline().meter(source),
                );
                assert_eq!(callback_ended, native["ended"] == true);
                assert_eq!(effects, native["dispatches"].as_u64().unwrap() as usize);
                assert_eq!(
                    host.commands.battle().actor(5).unwrap().vitals.current.hp,
                    before,
                );
                assert_eq!(
                    host.commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .current
                        .mp,
                    0,
                );
                assert_eq!(
                    host.commands
                        .battle()
                        .party_magic()
                        .unwrap()
                        .progress(source as i32, 301)
                        .unwrap()
                        .uses,
                    0,
                );
                assert!(host.commands.spell_action(admitted[0]).is_err());
            }
            host.arena.scene.unload();
            checked += 1;
        }
    }
    assert_eq!(checked, expected_runs);
    assert_eq!(
        compared_frames,
        if mp_callbacks.is_some() { 1120 } else { 1688 }
    );
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_COMPLETED_GROUP_PACKET_ORACLE; no GPU"]
fn shipped_completed_group_packets_preserve_masks_and_return_before_publication() {
    use crate::openpal3::states::magic::MagicState;
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_COMPLETED_GROUP_PACKET_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        match slot {
            0 => "101",
            4 => "102",
            _ => "B06",
        }
        .to_owned()
    });
    let native_slot = |slot| match slot {
        10 => 8,
        8 => 11,
        _ => slot,
    };
    let mut checked = 0;
    let mut frames = 0;
    for size in [[800., 600.], [1200., 700.]] {
        let scale = (size[0] / 800.0_f32).min(size[1] / 600.);
        let canvas = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
        let origin = [
            (canvas[0] + 10. * scale).floor(),
            (canvas[1] + 225. * scale).floor(),
        ];
        for case in native["cases"].as_array().unwrap() {
            let source = case["source"].as_u64().unwrap() as usize;
            let reacting = case["reaction"] == true;
            let rejected = case["kind"] == "all-dead";
            let mut host = casting_host(assets.clone(), source);
            host.time = 0.;
            let actors = std::array::from_fn(|slot| {
                host.commands
                    .battle()
                    .actor(slot)
                    .cloned()
                    .map(|mut actor| {
                        actor.attributes.speed = if slot < 5 { 20 } else { -4 };
                        actor
                    })
            });
            let mut magic = MagicState::default();
            assert!(magic.learn(source as i32, 321, &assets.stats_data()));
            let mut battle =
                BattleState::new(actors, Opening::PartyReady, 6, 0).with_party_magic(magic);
            battle.timeline_mut().set_progress(4 - source, 0, 0, false);
            host.commands = BattleCommands::new(battle);
            host.commands.set_running(true);
            host.enable_trial_casting(&assets).unwrap();
            if case["kind"] == "revive" {
                let actor = host
                    .commands
                    .battle_mut_for_test()
                    .actor_mut_for_test(10)
                    .unwrap();
                actor.vitals.enabled = false;
                actor.vitals.current.hp = 0;
            }
            host.set_ui_skin(skin.clone(), &models).unwrap();
            assert!(host.select_source(source));
            let ui_manager = crate::test_imgui::ui_manager();
            let context = ui_manager.imgui_context();
            context.context_mut().set_ini_filename(None);
            context.context_mut().io_mut().display_size = size;
            context.context_mut().io_mut().delta_time = 0.016;
            context
                .context_mut()
                .io_mut()
                .config_input_trickle_event_queue = false;
            context.context_mut().fonts().build_rgba32_texture();
            // Supply the native fixture's remembered Earth tab through real input.
            assert!(host.ui.open_spells(&host.commands));
            context
                .context_mut()
                .io_mut()
                .add_mouse_pos_event([canvas[0] + 186. * scale, canvas[1] + 321. * scale]);
            for index in 0..13 {
                context
                    .context_mut()
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, index == 1 || index == 2);
                ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                context.context_mut().render();
            }
            host.ui.cancel();
            assert!(host.select_source(source));
            host.ui.take_audio();
            let rng = *host.commands.battle().rng();
            let magic = host.commands.battle().party_magic().cloned();
            let completed = case["completed"].as_u64().unwrap() as usize;
            let steps = case["steps"].as_array().unwrap();
            let reaction_at = reacting.then(|| {
                steps
                    .iter()
                    .position(|frame| frame["after_selector"]["source_tasks"] == 1)
                    .unwrap()
            });
            let mut published = None;
            for (index, frame) in steps.iter().enumerate() {
                if reaction_at == Some(index) {
                    host.receive_damage(source).unwrap();
                }
                if let Some(changes) = frame["role_changes"].as_object() {
                    for slot in changes["slots"].as_array().unwrap() {
                        let slot = slot.as_u64().unwrap() as usize;
                        let slot = if slot == 8 { 10 } else { slot };
                        let alive = changes["alive"] == true;
                        let actor = host
                            .commands
                            .battle_mut_for_test()
                            .actor_mut_for_test(slot)
                            .unwrap();
                        actor.vitals.enabled = alive;
                        actor.vitals.current.hp = if alive { 100 } else { 0 };
                    }
                }
                let report = host.advance(0.).unwrap();
                assert!(report.ui_command.is_none(), "{} frame{index}", case["kind"]);
                let point = frame["mouse"].as_array().unwrap();
                let position = if point[0].as_f64().unwrap() > 300. {
                    [size[0] - 1., 100.]
                } else {
                    [
                        origin[0] + point[0].as_f64().unwrap() as f32 * scale,
                        origin[1] + point[1].as_f64().unwrap() as f32 * scale,
                    ]
                };
                assert!(
                    point[0].as_f64().unwrap() < 300.
                        || !host
                            .arena
                            .target_hits(size, position)
                            .into_iter()
                            .any(|hit| hit)
                );
                context.context_mut().io_mut().add_mouse_pos_event(position);
                context
                    .context_mut()
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, frame["down"] == true);
                ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                assert!(context.context_mut().render().total_vtx_count > 0);
                let expected = &frame["after_selector"];
                assert_eq!(host.ui.selected_source(), Some(source));
                assert_eq!(
                    host.ui.selected_scene_labels(&host.commands),
                    std::array::from_fn(|slot| expected["labels"][native_slot(slot)] == 1),
                    "labels source{source} {} reaction{reacting} frame{index}",
                    case["kind"],
                );
                let selected = host.ui.selected_scene_actors(&host.commands);
                for slot in 5..ACTOR_SLOTS {
                    assert_eq!(
                        selected[slot],
                        expected["models"][native_slot(slot)] == 1,
                        "model source{source} {} frame{index} slot{slot}",
                        case["kind"],
                    );
                }
                let mut sounds = if index == 0 { vec!["wa003"] } else { vec![] };
                sounds.extend(
                    frame["events"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|event| event["kind"] == "sound")
                        .map(|event| event["name"].as_str().unwrap()),
                );
                assert_eq!(
                    host.ui
                        .take_audio()
                        .iter()
                        .map(|cue| cue.name.as_str())
                        .collect::<Vec<_>>(),
                    sounds,
                    "audio source{source} {} frame{index}",
                    case["kind"],
                );
                if reaction_at.is_some_and(|start| index >= start) {
                    assert!(!host.actor_tasks[source].is_idle());
                    let role =
                        RoleController::get_role_controller(host.arena.actor(source).unwrap())
                            .unwrap();
                    assert_eq!(
                        role.inner::<RoleController>().active_animation_name(),
                        "z05"
                    );
                }
                frames += 1;
                if expected["pending"] == true {
                    assert_eq!(index, completed + 1);
                    published = Some(expected);
                    break;
                }
            }
            assert_eq!(published.is_none(), rejected);
            let report = host.advance(0.).unwrap();
            if let Some(packet) = published {
                let id = report.ui_command.unwrap().unwrap_or_else(|error| {
                    panic!(
                        "source{source} {} reaction{reacting}: {error:?}",
                        case["kind"]
                    )
                });
                assert_eq!(host.commands.spell_action(id).unwrap(), (source, 321));
                assert_eq!(
                    host.commands.command_targets(id).unwrap(),
                    std::array::from_fn(|slot| {
                        slot != 8
                            && packet["packet_bytes"][0x1d + native_slot(slot)]
                                .as_u64()
                                .is_some_and(|bit| bit != 0)
                    }),
                );
            } else {
                assert!(report.ui_command.is_none());
            }
            assert!(host.blocked().is_none());
            assert_eq!(*host.commands.battle().rng(), rng);
            assert_eq!(host.commands.battle().party_magic(), magic.as_ref());
            assert_eq!(
                host.commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .current
                    .mp,
                10000,
            );
            if reacting {
                assert!(!host.actor_tasks[source].is_idle());
            }
            host.arena.scene.unload();
            checked += 1;
        }
    }
    assert_eq!((checked, frames), (32, 976));
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and preparation retirement/model oracles; no GPU"]
fn shipped_preparation_idle_preserves_default_and_command_ownership() {
    use super::super::timeline::READY_THRESHOLD;
    use crate::openpal3::{scene::RoleAnimationRepeatMode, states::magic::MagicState};

    fn queued_preparation_host(
        assets: Rc<AssetManager>,
        source: usize,
    ) -> Box<BattlePresentationHost> {
        let mut host = casting_host(assets.clone(), source);
        host.time = 0.;
        let mut magic = MagicState::default();
        assert!(magic.learn(source as i32, 301, &assets.stats_data()));
        let actors = std::array::from_fn(|slot| {
            host.commands
                .battle()
                .actor(slot)
                .cloned()
                .map(|mut actor| {
                    actor.vitals.current.hp = 100;
                    actor.vitals.maximum.hp = 100;
                    actor
                })
        });
        host.commands = BattleCommands::new(
            BattleState::new(actors, Opening::PartyReady, 6, 0).with_party_magic(magic),
        );
        host.commands.set_running(true);
        host.queue_player_spell_command(source, 301, SpellTargets::Single(5))
            .unwrap();
        host
    }

    let oracle = |name| -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(std::env::var(name).unwrap()).unwrap()).unwrap()
    };
    let retirement = oracle("PAL3_PREPARATION_RETIREMENT_ORACLE");
    let models = oracle("PAL3_PREPARATION_MODEL_FRAME_ORACLE");
    let reactions = oracle("PAL3_PREPARATION_REACTION_MODEL_ORACLE");
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let mut retired = 0;
    for case in retirement["cases"].as_array().unwrap() {
        let source = case["source"].as_u64().unwrap() as usize;
        let outcome = case["outcome"].as_str().unwrap();
        // Silence is a controlled condition leaf, not a live rendered status;
        // unready commands are rejected before this host admits them.
        if matches!(outcome, "silenced" | "unready") {
            continue;
        }
        let mut host = queued_preparation_host(assets.clone(), source);
        host.advance(0.).unwrap();
        let controller =
            RoleController::get_role_controller(host.arena.actor(source).unwrap()).unwrap();
        let role = controller.inner::<RoleController>();
        assert_eq!(case["initial"]["source_state"], 4);
        assert_eq!(role.active_animation_name(), "z061");
        let playback = host.actor_playback(source).unwrap();
        match outcome {
            "ready" => {
                host.commands
                    .battle_mut_for_test()
                    .timeline_mut()
                    .set_progress(source, 0, READY_THRESHOLD, true);
            }
            "interrupted" => {
                host.commands
                    .battle_mut_for_test()
                    .timeline_mut()
                    .set_progress(source, 5750, 0, false);
            }
            "enemies-gone" => {
                for target in [5, 10] {
                    host.commands
                        .battle_mut_for_test()
                        .actor_mut_for_test(target)
                        .unwrap()
                        .vitals
                        .enabled = false;
                }
            }
            "fatal" => {
                host.commands
                    .battle_mut_for_test()
                    .mutate_hp_for_test(source, -200);
                host.receive_damage(source).unwrap();
            }
            "active" => {}
            _ => panic!("Unknown native retirement control"),
        }
        host.advance(0.).unwrap();
        assert_eq!(
            host.queued[source].is_some(),
            case["final"]["preparation_active"] == true
        );
        assert_eq!(
            host.commands
                .battle()
                .timeline()
                .meter(source)
                .unwrap()
                .preparing,
            case["final"]["preparing"] == true,
        );
        match outcome {
            "active" => assert_eq!(host.actor_playback(source).unwrap(), playback),
            "ready" => {
                assert!(host.casts[source].is_some());
                assert!(host.preparation_idle_playback[source].is_none());
            }
            "fatal" => {
                for _ in 0..8 {
                    host.arena.actor(source).unwrap().update(10.);
                    host.arena.actor(source).unwrap().update(0.);
                    host.advance(0.).unwrap();
                }
                assert_eq!(role.active_animation_name(), "z18");
            }
            _ => assert_eq!(role.active_animation_name(), "z04"),
        }
        assert!(host.blocked().is_none());
        host.arena.scene.unload();
        retired += 1;
    }
    assert_eq!(retired, 10);
    for case in models["cases"].as_array().unwrap() {
        let source = case["source"].as_u64().unwrap() as usize;
        let mut host = queued_preparation_host(assets.clone(), source);
        host.advance(0.).unwrap();
        let entity = host.arena.actor(source).unwrap();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let animation = controller.inner::<RoleController>().active_animation();
        let mesh = animation.inner::<AnimatedMeshComponent>();
        assert!(mesh.set_playback_rate(case["rate"].as_f64().unwrap() as f32));
        let playback = host.actor_playback(source).unwrap();
        assert_eq!(case["starts"].as_array().unwrap().len(), 1);
        for frame in case["frames"].as_array().unwrap() {
            assert_eq!(frame["selected"], 34);
            assert_eq!(frame["state"], 1);
            entity.update(case["render_delta"].as_f64().unwrap() as f32);
            entity.update(0.);
            host.advance(0.).unwrap();
            assert_eq!(host.actor_playback(source).unwrap(), playback);
            assert!(!mesh.is_to_hold());
            assert!(!mesh.is_to_end());
        }
        host.arena.scene.unload();
    }
    for case in reactions["cases"].as_array().unwrap() {
        let source = case["source"].as_u64().unwrap() as usize;
        let mut host = queued_preparation_host(assets.clone(), source);
        host.advance(0.).unwrap();
        let controller =
            RoleController::get_role_controller(host.arena.actor(source).unwrap()).unwrap();
        let mut plays = vec!["z061".to_owned()];
        let mut over = None;
        let mut finished = false;
        for frame in 0..240 {
            if frame == 2 {
                host.commands
                    .battle_mut_for_test()
                    .mutate_hp_for_test(source, -10);
                host.receive_damage(source).unwrap();
            }
            if frame > 0 {
                let report = host.advance(0.).unwrap();
                if report
                    .reactions
                    .iter()
                    .any(|(slot, step)| *slot == source && step.over)
                {
                    over = Some(frame);
                    assert_eq!(
                        controller.inner::<RoleController>().active_animation_name(),
                        "z05"
                    );
                    assert!(host.preparation_idle_playback[source].is_none());
                }
                if report
                    .reactions
                    .iter()
                    .any(|(slot, step)| *slot == source && step.finished)
                {
                    assert_eq!(frame, over.unwrap() + 1);
                    finished = true;
                }
            }
            let clip = controller.inner::<RoleController>().active_animation_name();
            if plays.last() != Some(&clip) {
                plays.push(clip);
            }
            if finished {
                break;
            }
            host.arena
                .actor(source)
                .unwrap()
                .update(case["render_delta"].as_f64().unwrap() as f32);
        }
        assert!(finished);
        assert_eq!(
            plays,
            case["plays"]
                .as_array()
                .unwrap()
                .iter()
                .map(|play| play["name"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>(),
        );
        let native_over = case["completed"].as_u64().unwrap() as usize;
        assert_eq!(case["frames"][native_over]["pose"], 33);
        assert_eq!(case["frames"][native_over + 1]["pose"], 34);
        assert!(host.preparation_idle_playback[source].is_some());
        host.arena.scene.unload();
    }
    for source in [0, 4] {
        let mut host = queued_preparation_host(assets.clone(), source);
        let id = host.queued[source].take().unwrap();
        host.commands.cancel(id).unwrap();
        let other = 4 - source;
        host.queue_defend_command(other).unwrap();
        host.queue_defend_command(source).unwrap();
        host.advance(0.).unwrap();
        for _ in 0..32 {
            for slot in [source, other] {
                host.arena.actor(slot).unwrap().update(10.);
                host.arena.actor(slot).unwrap().update(0.);
            }
            host.advance(0.).unwrap();
            if host.guards[source].is_none() && host.guards[other].is_none() {
                break;
            }
        }
        assert!(host.guard_idle_playback[source].is_some());
        host.commands
            .battle_mut_for_test()
            .timeline_mut()
            .set_progress(other, READY_THRESHOLD, 0, false);
        host.advance(0.).unwrap();
        assert!(host.guard_idle_playback[other].is_none());
        host.commands
            .battle_mut_for_test()
            .timeline_mut()
            .set_progress(source, READY_THRESHOLD, 0, false);
        host.queue_player_spell_command(source, 301, SpellTargets::Single(5))
            .unwrap();
        host.advance(0.).unwrap();
        let controller =
            RoleController::get_role_controller(host.arena.actor(source).unwrap()).unwrap();
        let priority = models["guard_priority"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["source"] == source)
            .unwrap();
        assert_eq!(priority["preparing"], 34);
        assert_eq!(
            controller.inner::<RoleController>().active_animation_name(),
            "z061"
        );
        assert!(
            host.commands
                .battle()
                .actor(source)
                .unwrap()
                .vitals
                .defending
        );
        assert!(host.preparation_idle_playback[source].is_some());
        assert!(host.guard_idle_playback[source].is_none());
        host.advance(0.).unwrap();
        host.commands
            .battle_mut_for_test()
            .timeline_mut()
            .cancel_action(source);
        host.advance(0.).unwrap();
        assert_eq!(priority["retired"], 42);
        assert_eq!(
            controller.inner::<RoleController>().active_animation_name(),
            "z141"
        );
        assert!(host.preparation_idle_playback[source].is_none());
        assert!(host.guard_idle_playback[source].is_some());
        host.commands
            .battle_mut_for_test()
            .timeline_mut()
            .set_progress(source, READY_THRESHOLD, 0, false);
        host.advance(0.).unwrap();
        assert_eq!(
            controller.inner::<RoleController>().active_animation_name(),
            "z04"
        );
        assert!(host.guard_idle_playback[source].is_none());
        host.arena.scene.unload();
        for invalidation in [
            "unload",
            "role-replay",
            "mesh-replay",
            "reaction-role-replay",
            "reaction-mesh-replay",
            "finished-reaction-replay",
        ] {
            let mut host = queued_preparation_host(assets.clone(), source);
            host.advance(0.).unwrap();
            let controller =
                RoleController::get_role_controller(host.arena.actor(source).unwrap()).unwrap();
            if invalidation.contains("reaction") {
                host.receive_damage(source).unwrap();
                if invalidation == "finished-reaction-replay" {
                    host.advance(0.).unwrap();
                    for _ in 0..8 {
                        host.arena.actor(source).unwrap().update(10.);
                        host.arena.actor(source).unwrap().update(0.);
                        if host
                            .advance(0.)
                            .unwrap()
                            .reactions
                            .iter()
                            .any(|(slot, step)| *slot == source && step.over)
                        {
                            break;
                        }
                    }
                    assert!(host.actor_tasks[source].is_idle());
                    assert!(host.idle_reactions[source].is_some());
                }
                assert!(host.preparation_idle_playback[source].is_none());
            }
            match invalidation {
                "unload" => host.arena.actor(source).unwrap().unload(),
                "role-replay" | "reaction-role-replay" | "finished-reaction-replay" => assert!(
                    controller
                        .inner::<RoleController>()
                        .try_play_anim("z061", RoleAnimationRepeatMode::Loop)
                ),
                "mesh-replay" | "reaction-mesh-replay" => controller
                    .inner::<RoleController>()
                    .active_animation()
                    .inner::<AnimatedMeshComponent>()
                    .replay_preserving_animation_events(),
                _ => unreachable!(),
            }
            let before = host.time;
            let meter = *host.commands.battle().timeline().meter(source).unwrap();
            assert!(host.advance(0.016).is_err());
            assert_eq!(host.time, before);
            assert_eq!(
                *host.commands.battle().timeline().meter(source).unwrap(),
                meter
            );
            host.arena.scene.unload();
        }
        let mut host = queued_preparation_host(assets.clone(), source);
        let controller =
            RoleController::get_role_controller(host.arena.actor(source).unwrap()).unwrap();
        assert_eq!(
            controller.inner::<RoleController>().active_animation_name(),
            "z04"
        );
        for _ in 0..2 {
            let id = host.actor_tasks[source]
                .inject(ActorTaskMode::Interrupt, Phase::Reaction(None))
                .unwrap();
            host.actor_tasks[source].finish(id).unwrap();
        }
        host.advance(0.).unwrap();
        assert_eq!(
            controller.inner::<RoleController>().active_animation_name(),
            "z061"
        );
        assert!(!host.actor_tasks[source].is_idle());
        assert!(!host.actor_idle()[source]);
        host.arena.scene.unload();
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and fatal Defend/nonfatal selector reaction oracles"]
fn shipped_fatal_defend_wheel_handoffs_start_only_live_guards() {
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let mut cases = Vec::new();
    for variable in [
        "PAL3_FATAL_DEFEND_WHEEL_ORACLE",
        "PAL3_NONFATAL_SELECTOR_REACTION_ORACLE",
    ] {
        let native: serde_json::Value =
            serde_json::from_slice(&std::fs::read(std::env::var(variable).unwrap()).unwrap())
                .unwrap();
        cases.extend(native["cases"].as_array().unwrap().iter().cloned());
    }
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        match slot {
            0 => "101",
            4 => "102",
            _ => "B06",
        }
        .to_owned()
    });
    let mut checked = 0;
    for size in [[800., 600.], [1200., 700.]] {
        let scale = (size[0] / 800.0_f32).min(size[1] / 600.);
        let origin = [
            ((size[0] - 800. * scale) / 2. + 10. * scale).floor(),
            ((size[1] - 600. * scale) / 2. + 225. * scale).floor(),
        ];
        for case in &cases {
            let source = case["source"].as_u64().unwrap() as usize;
            let other = case["other"].as_u64().unwrap() as usize;
            let expected_guard = if case["kind"] != "fatal-source" {
                Some(source)
            } else if case["boundary"] == "pressed" && case["other_ready"] == true {
                Some(other)
            } else {
                None
            };
            let mut host = casting_host(assets.clone(), source);
            host.time = 0.;
            let actors = std::array::from_fn(|slot| {
                host.commands
                    .battle()
                    .actor(slot)
                    .cloned()
                    .map(|mut actor| {
                        if slot < 5 {
                            actor.vitals.current.hp = 100;
                            actor.vitals.maximum.hp = 100;
                        }
                        actor
                    })
            });
            host.commands =
                BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 6, 0));
            host.commands.set_running(true);
            if case["other_ready"] == false {
                assert!(
                    host.commands
                        .battle_mut_for_test()
                        .timeline_mut()
                        .set_progress(other, 0, 0, false)
                );
            }
            host.set_ui_skin(skin.clone(), &models).unwrap();
            assert!(host.select_source(source));
            let rng = *host.commands.battle().rng();
            let ui_manager = crate::test_imgui::ui_manager();
            let context = ui_manager.imgui_context();
            context.context_mut().set_ini_filename(None);
            context.context_mut().io_mut().display_size = size;
            context.context_mut().io_mut().delta_time = 0.016;
            context
                .context_mut()
                .io_mut()
                .config_input_trickle_event_queue = false;
            context.context_mut().fonts().build_rgba32_texture();
            let mut admitted = Vec::new();
            for (index, frame) in case["steps"].as_array().unwrap().iter().enumerate() {
                if let Some(change) = frame["hp_change"].as_object() {
                    let victim = change["slot"].as_u64().unwrap() as usize;
                    host.commands
                        .battle_mut_for_test()
                        .mutate_hp_for_test(victim, change["delta"].as_i64().unwrap() as i32);
                    if matches!(
                        case["kind"].as_str(),
                        Some("nonfatal-source" | "nonfatal-other")
                    ) && case["notice"] != true
                    {
                        // The original selector oracle suppresses nonfatal group6.
                        host.apply_death_presentations().unwrap();
                    } else {
                        host.receive_damage(victim).unwrap();
                    }
                }
                let step = host.advance(0.).unwrap();
                if let Some(command) = step.ui_command {
                    let id = command.unwrap();
                    assert_eq!(index, 6, "{case}");
                    let slot = expected_guard.unwrap();
                    assert_eq!(host.queued[slot], Some(id));
                    admitted.push(id);
                }
                let point = frame["mouse"].as_array().unwrap();
                context.context_mut().io_mut().add_mouse_pos_event([
                    origin[0] + point[0].as_f64().unwrap() as f32 * scale,
                    origin[1] + point[1].as_f64().unwrap() as f32 * scale,
                ]);
                context
                    .context_mut()
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, frame["down"] == true);
                ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                context.context_mut().render();
                if case["owned_replay"] == true {
                    assert_eq!(
                        host.ui.selected_source(),
                        frame["after_selector"]["source"]
                            .as_i64()
                            .and_then(|slot| usize::try_from(slot).ok()),
                        "source{source} {} {} ready{} frame{index}",
                        case["boundary"],
                        case["kind"],
                        case["other_ready"],
                    );
                    assert_eq!(
                        host.ui.selected_scene_labels(&host.commands),
                        std::array::from_fn(|slot| {
                            frame["after_selector"]["labels"][slot] == 1
                        }),
                    );
                }
                let audio = host.ui.take_audio();
                if case["owned_replay"] == true {
                    let mut expected = Vec::new();
                    if index == 0 {
                        expected.push("wa003");
                    }
                    expected.extend(
                        frame["events"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter(|event| event["kind"] == "sound")
                            .map(|event| event["name"].as_str().unwrap()),
                    );
                    assert_eq!(
                        audio
                            .iter()
                            .map(|cue| cue.name.as_str())
                            .collect::<Vec<_>>(),
                        expected,
                    );
                }
                assert!(host.blocked().is_none());
            }
            assert_eq!(admitted.len(), usize::from(expected_guard.is_some()));
            if let Some(slot) = expected_guard {
                let role =
                    RoleController::get_role_controller(host.arena.actor(slot).unwrap()).unwrap();
                assert_eq!(
                    role.inner::<RoleController>().active_animation_name(),
                    if case["notice"] == true && case["victim_selected"] == true {
                        "z05"
                    } else {
                        "z14"
                    },
                );
                assert!(host.guards[slot].is_some());
                let mut activations = 0;
                for _ in 0..8 {
                    host.arena.actor(slot).unwrap().update(10.);
                    host.arena.actor(slot).unwrap().update(0.);
                    let step = host.advance(0.).unwrap();
                    activations += step
                        .guards
                        .iter()
                        .filter(|(source, guard)| *source == slot && guard.activated)
                        .count();
                    if step
                        .guards
                        .iter()
                        .any(|(source, guard)| *source == slot && guard.finished)
                    {
                        break;
                    }
                }
                assert_eq!(activations, 1);
                assert!(host.commands.battle().actor(slot).unwrap().vitals.defending);
                assert_eq!(
                    role.inner::<RoleController>().active_animation_name(),
                    "z141"
                );
            }
            for slot in [source, other] {
                if Some(slot) != expected_guard {
                    assert!(host.queued[slot].is_none());
                    assert!(host.guards[slot].is_none());
                    assert!(!host.commands.battle().actor(slot).unwrap().vitals.defending);
                }
                assert_eq!(
                    host.commands
                        .battle()
                        .actor(slot)
                        .unwrap()
                        .vitals
                        .current
                        .mp,
                    10000
                );
            }
            assert_eq!(*host.commands.battle().rng(), rng);
            host.arena.scene.unload();
            checked += 1;
        }
    }
    assert_eq!(checked, 88);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; UI-held real actor owners before admission"]
fn shipped_ui_selection_rejects_unloaded_owners_before_clocks() {
    use crate::openpal3::states::magic::MagicState;
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        match slot {
            0 => "101",
            4 => "102",
            _ => "B06",
        }
        .to_owned()
    });
    for source in [0, 4] {
        for phase in [
            "acquire",
            "wheel",
            "reaction",
            "reaction-stale",
            "list",
            "attack",
            "single",
            "group",
            "pending-attack",
            "pending-single",
            "pending-group",
            "defend",
        ] {
            for invalidation in ["source", "target"] {
                if invalidation == "target"
                    && matches!(
                        phase,
                        "acquire" | "wheel" | "reaction" | "reaction-stale" | "list" | "defend"
                    )
                {
                    continue;
                }
                let mut host = casting_host(assets.clone(), source);
                host.time = 0.;
                let group = if source == 0 { 316 } else { 321 };
                let mut magic = MagicState::default();
                for spell in [301, group] {
                    assert!(magic.learn(source as i32, spell, &assets.stats_data()));
                }
                let actors =
                    std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
                host.commands = BattleCommands::new(
                    BattleState::new(actors, Opening::PartyReady, 6, 0).with_party_magic(magic),
                );
                host.commands.set_running(true);
                host.enable_trial_casting(&assets).unwrap();
                host.set_ui_skin(skin.clone(), &models).unwrap();
                if phase == "acquire" {
                    host.arena.actor(source).unwrap().unload();
                    assert!(!host.select_source(source));
                    assert!(host.advance(0.016).unwrap().ui_command.is_none());
                    assert_eq!(
                        host.ui.selected_source(),
                        Some(if source == 0 { 4 } else { 0 })
                    );
                    assert!(host.queued[source].is_none());
                    host.arena.scene.unload();
                    continue;
                }
                assert!(host.select_source(source));
                if phase.contains("single") || phase.contains("group") || phase == "list" {
                    assert!(host.ui.open_spells(&host.commands));
                    if phase != "list" {
                        assert!(host.ui.begin_spell(
                            &host.commands,
                            if phase.contains("group") { group } else { 301 }
                        ));
                    }
                } else if phase.contains("attack") {
                    assert!(host.ui.begin_attack(&host.commands));
                } else if phase == "defend" {
                    assert!(host.select_defend());
                }
                if phase.starts_with("reaction") {
                    host.commands
                        .battle_mut_for_test()
                        .mutate_hp_for_test(source, -10);
                    host.receive_damage(source).unwrap();
                }
                let target = if phase.starts_with("pending-") {
                    assert!(host.ui.choose_target(&host.commands, 5));
                    5
                } else {
                    host.ui
                        .selected_scene_actors(&host.commands)
                        .into_iter()
                        .enumerate()
                        .find(|&(slot, selected)| slot >= 5 && selected)
                        .map_or(5, |(slot, _)| slot)
                };
                let magic = host.commands.battle().party_magic().unwrap().clone();
                let rng = *host.commands.battle().rng();
                if phase == "reaction-stale" {
                    RoleController::get_role_controller(host.arena.actor(source).unwrap())
                        .unwrap()
                        .inner::<RoleController>()
                        .replay_anim();
                } else {
                    host.arena
                        .actor(if invalidation == "source" {
                            source
                        } else {
                            target
                        })
                        .unwrap()
                        .unload();
                }
                let result = host.advance(0.016);
                assert_eq!(host.time, 0., "{source}/{phase}/{invalidation}");
                assert_eq!(host.commands.battle().timeline().time(), 0.);
                assert!(result.is_err(), "{source}/{phase}/{invalidation}");
                assert!(host.blocked().is_some());
                assert!(host.queued[source].is_none());
                assert!(!host.ui.is_open());
                assert_eq!(host.commands.battle().party_magic().unwrap(), &magic);
                assert_eq!(*host.commands.battle().rng(), rng);
                let meter = host.commands.battle().timeline().meter(source).unwrap();
                assert_eq!(
                    (meter.ready, meter.action, meter.preparing),
                    (11500, 0, false)
                );
                assert_eq!(
                    host.commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .current
                        .mp,
                    10000
                );
                host.arena.scene.unload();
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; source/arena unload between admission and startup"]
fn shipped_deferred_commands_reject_unloaded_owners_before_starting() {
    use crate::openpal3::states::magic::MagicState;

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for source in [0, 4] {
        for action in ["attack", "defend", "prepare", "instant", "single"] {
            for invalidation in ["source", "target", "arena"] {
                if (action == "defend" && invalidation == "target")
                    || (action == "single" && invalidation != "target")
                {
                    continue;
                }
                let mut host = casting_host(assets.clone(), source);
                let spell = if action == "single" {
                    301
                } else if source == 0 {
                    316
                } else {
                    321
                };
                let mut magic = MagicState::default();
                assert!(magic.learn(source as i32, spell, &assets.stats_data()));
                if action == "instant" {
                    let mut value = serde_json::to_value(&magic).unwrap();
                    value["learned"][source][spell.to_string()]["level"] = 3.into();
                    magic = serde_json::from_value(value).unwrap();
                }
                let actors =
                    std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
                host.commands = BattleCommands::new(
                    BattleState::new(actors, Opening::PartyReady, 6, 0).with_party_magic(magic),
                );
                host.commands.set_running(true);
                host.enable_trial_casting(&assets).unwrap();
                assert!(host.select_source(source));
                assert!(match action {
                    "attack" => host.select_attack_target(5),
                    "defend" => host.select_defend(),
                    _ => host.select_spell_target(spell, 5),
                });
                let id = host.advance(0.).unwrap().ui_command.unwrap().unwrap();
                assert_eq!(host.queued[source], Some(id));
                let time = host.commands.battle().timeline().time();
                let magic = host.commands.battle().party_magic().unwrap().clone();
                let rng = *host.commands.battle().rng();
                if invalidation == "arena" {
                    host.arena.scene.unload();
                } else {
                    host.arena
                        .actor(if invalidation == "source" { source } else { 5 })
                        .unwrap()
                        .unload();
                    assert!(host.arena.scene.is_active());
                }
                assert!(
                    host.advance(0.016).is_err(),
                    "{source}/{action}/{invalidation}"
                );
                assert!(host.blocked().is_some());
                assert_eq!(host.commands.battle().timeline().time(), time);
                assert_eq!(host.time, time);
                assert_eq!(host.queued[source], Some(id));
                assert_eq!(host.commands.battle().party_magic().unwrap(), &magic);
                assert_eq!(*host.commands.battle().rng(), rng);
                let meter = host.commands.battle().timeline().meter(source).unwrap();
                assert_eq!(
                    (meter.ready, meter.action, meter.preparing),
                    (11500, 0, false)
                );
                assert!(host.melees[source].is_none());
                assert!(host.guards[source].is_none());
                assert!(host.casts[source].is_none());
                assert_eq!(
                    host.commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .current
                        .mp,
                    10000
                );
                host.arena.scene.unload();
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; original actors and CPU host, not native GPU"]
fn shipped_disabled_guard_rejects_stale_playback_and_unloaded_owners() {
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for source in [0, 4] {
        for invalidation in ["role", "mesh", "unload"] {
            let mut host = Box::new(live_admission_host(assets.clone(), source, 0));
            host.queue_defend_command(source).unwrap();
            host.advance(0.).unwrap();
            let entity = host.arena.actor(source).unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            let actors = std::array::from_fn(|slot| {
                host.commands
                    .battle()
                    .actor(slot)
                    .cloned()
                    .map(|mut actor| {
                        if slot == source {
                            actor.vitals.enabled = false;
                            actor.vitals.current.hp = 0;
                        }
                        actor
                    })
            });
            *host.commands.battle_mut_for_test() =
                BattleState::new(actors, Opening::PartyReady, 6, 0);
            match invalidation {
                "role" => role.replay_anim(),
                "mesh" => role.active_animation().play(true),
                "unload" => entity.unload(),
                _ => unreachable!(),
            }
            assert!(host.advance(0.).is_err(), "{source}/{invalidation}");
            assert!(host.blocked().is_some());
            assert!(
                !host
                    .commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .defending
            );
            host.arena.scene.unload();
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; real actor clips and CPU host, not native GPU"]
fn shipped_player_spell_ui_dispatches_z06_and_one_owned_effect() {
    use crate::openpal3::{
        combat::{
            lifecycle::{BattleOutcome, BattleSettings},
            settlement::BattleSettlement,
        },
        states::persistent_state::PersistentState,
    };
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let data = assets.stats_data();
    let mut host = casting_host(assets.clone(), 0);
    let actors = std::array::from_fn(|slot| {
        host.commands
            .battle()
            .actor(slot)
            .cloned()
            .map(|mut actor| {
                if slot >= 5 {
                    actor.vitals.current.hp = 1;
                }
                actor
            })
    });
    let mut state = PersistentState::new("OpenPAL3".into());
    for role in 0..5 {
        state.party_mut().set_in_team(role, [0, 4].contains(&role));
        while state.stats().character(role).unwrap().level() < 20 {
            assert!(state.stats_mut().advance_level(role, &data));
        }
    }
    assert!(state.magic_mut().learn(0, 316, &data));
    host.commands = BattleCommands::new(
        BattleState::new(actors.clone(), Opening::PartyReady, 6, 0)
            .with_party_magic(state.magic().clone()),
    );
    host.commands.set_running(true);
    host.enable_trial_casting(&assets).unwrap();
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        if slot == 0 {
            "101"
        } else if slot == 4 {
            "102"
        } else {
            "B06"
        }
        .to_owned()
    });
    let guard_oracle: Option<serde_json::Value> =
        std::env::var("PAL3_DEFEND_GROUP_DISPATCH_ORACLE")
            .ok()
            .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap());
    let frame_oracle: Option<serde_json::Value> = std::env::var("PAL3_DEFEND_OUTER_FRAME_ORACLE")
        .ok()
        .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap());
    let model_oracle: Option<serde_json::Value> = std::env::var("PAL3_DEFEND_MODEL_FRAME_ORACLE")
        .ok()
        .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap());
    let disabled_guard_oracle: Option<serde_json::Value> =
        std::env::var("PAL3_DISABLED_GUARD_COMPLETION_ORACLE")
            .ok()
            .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap());
    for (source, early_ready, paused_wheel, overflow, disabled) in [
        (0, false, false, false, false),
        (0, true, false, false, false),
        (4, false, false, false, false),
        (4, true, false, false, false),
        (0, false, true, false, false),
        (4, false, true, false, false),
        (0, false, true, true, false),
        (4, false, true, true, false),
        (0, false, true, true, true),
        (4, false, true, true, true),
    ] {
        let native = guard_oracle.as_ref().map(|oracle| {
            oracle["cases"]
                .as_array()
                .unwrap()
                .iter()
                .find(|case| {
                    case["source"] == source
                        && case["variant"] == if early_ready { "early_ready" } else { "normal" }
                })
                .unwrap()
        });
        let native_model = model_oracle.as_ref().map(|oracle| {
            oracle["cases"]
                .as_array()
                .unwrap()
                .iter()
                .find(|case| {
                    case["source"] == source
                        && case["paused"] == paused_wheel
                        && case["rate"] == 1.
                        && case["render_delta"] == 0.125
                })
                .unwrap()
        });
        let mut guard = Box::new(live_admission_host(assets.clone(), source, 0));
        // These bounded guard oracles install the manager directly in slot0.
        guard.commands.set_player_manager_slot_for_test(0);
        for slot in [0, 4, 5, 10].into_iter().filter(|&slot| slot != source) {
            guard
                .commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(slot, 0, 0, false);
        }
        guard.set_ui_skin(skin.clone(), &models).unwrap();
        assert!(guard.select_source(source));
        let anchor = guard
            .arena
            .label_anchor(
                source,
                guard.commands.battle().actor(source).unwrap().role_id,
            )
            .unwrap();
        assert!(
            guard
                .ui
                .scene_label(
                    &guard.commands,
                    &guard.arena.scene.camera(),
                    [800., 600.],
                    source,
                    anchor,
                )
                .is_some()
        );
        assert!(
            guard
                .commands
                .battle()
                .timeline()
                .meter(source)
                .unwrap()
                .held()
        );
        assert!(guard.guards[source].is_none());
        let ui_manager = crate::test_imgui::ui_manager();
        let context = ui_manager.imgui_context();
        context.context_mut().set_ini_filename(None);
        context.context_mut().io_mut().display_size = [800., 600.];
        context.context_mut().fonts().build_rgba32_texture();
        context
            .context_mut()
            .io_mut()
            .add_mouse_pos_event([144., 404.]);
        for (frame, down) in [false, true, true, false, false, false, false]
            .into_iter()
            .enumerate()
        {
            context
                .context_mut()
                .io_mut()
                .add_mouse_button_event(imgui::MouseButton::Left, down);
            ui_frame(&ui_manager, |manager| guard.draw_ui(manager, &models));
            let mut raw_context = context.context_mut();
            let draw = raw_context.render();
            let wheel_visible = draw.draw_lists().any(|list| {
                list.vtx_buffer()
                    .iter()
                    .any(|vertex| vertex.pos == [10., 225.])
            });
            assert_eq!(
                wheel_visible,
                frame < 5,
                "source{source} early{early_ready} paused{paused_wheel} overflow{overflow} disabled{disabled} frame{frame}"
            );
            assert!(guard.guards[source].is_none());
        }
        assert!(
            guard
                .ui
                .scene_label(
                    &guard.commands,
                    &guard.arena.scene.camera(),
                    [800., 600.],
                    source,
                    anchor,
                )
                .is_some()
        );
        let id = guard
            .advance(if paused_wheel { 0.125 } else { 0. })
            .unwrap()
            .ui_command
            .unwrap()
            .unwrap();
        assert!(guard.guards[source].is_some());
        assert!(!guard.ui.is_open());
        assert!(
            !guard
                .commands
                .battle()
                .timeline()
                .meter(source)
                .unwrap()
                .held()
        );
        assert!(
            guard
                .ui
                .scene_label(
                    &guard.commands,
                    &guard.arena.scene.camera(),
                    [800., 600.],
                    source,
                    anchor,
                )
                .is_none()
        );
        let entity = guard.arena.actor(source).unwrap();
        assert_eq!(
            RoleController::get_role_controller(entity.clone())
                .unwrap()
                .inner::<RoleController>()
                .active_animation_name(),
            "z14"
        );
        let guard_ready = guard
            .commands
            .battle()
            .timeline()
            .meter(source)
            .unwrap()
            .ready;
        if paused_wheel {
            assert!(guard_ready > 0);
        } else {
            assert_eq!(guard_ready, 0);
        }
        assert!(
            !guard
                .commands
                .battle()
                .actor(source)
                .unwrap()
                .vitals
                .defending
        );
        let other_source = if source == 0 { 4 } else { 0 };
        if paused_wheel {
            guard
                .commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(other_source, 11500, 0, false);
            assert!(guard.select_source(other_source));
            let step = guard.advance(0.125).unwrap();
            assert!(step.guards.iter().all(|(_, step)| !step.activated));
            assert!(guard.commands.battle().timeline().paused());
            assert!(guard.ui.is_open());
            assert_eq!(
                guard
                    .commands
                    .battle()
                    .timeline()
                    .meter(source)
                    .unwrap()
                    .ready,
                guard_ready
            );
            ui_frame(&ui_manager, |manager| guard.draw_ui(manager, &models));
            context.context_mut().render();
        }
        if overflow {
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let mesh = controller.inner::<RoleController>().active_animation();
            let component = mesh.inner::<AnimatedMeshComponent>();
            component.set_animation_events(
                (0..8)
                    .map(|_| {
                        radiance::components::mesh::event::AnimationEvent::new("over".into(), 0.01)
                    })
                    .collect(),
            );
            entity.update(10.);
            entity.update(0.);
            assert!(component.animation_events_overflowed());
            if disabled {
                let actors = std::array::from_fn(|slot| {
                    guard
                        .commands
                        .battle()
                        .actor(slot)
                        .cloned()
                        .map(|mut actor| {
                            if slot == source {
                                actor.vitals.enabled = false;
                                actor.vitals.current.hp = 0;
                            }
                            actor
                        })
                });
                let mut battle = BattleState::new(actors, Opening::PartyReady, 6, 0);
                std::mem::swap(
                    battle.timeline_mut(),
                    guard.commands.battle_mut_for_test().timeline_mut(),
                );
                *guard.commands.battle_mut_for_test() = battle;
                assert!(guard.advance(0.).unwrap().guards[0].1.activated);
                assert!(guard.advance(0.).unwrap().guards[0].1.finished);
                assert!(guard.guards[source].is_none());
                assert!(guard.blocked().is_none());
                assert!(guard.ui.is_open());
                assert!(
                    guard
                        .commands
                        .battle()
                        .timeline()
                        .meter(other_source)
                        .unwrap()
                        .held()
                );
                assert_eq!(
                    controller.inner::<RoleController>().active_animation_name(),
                    "z18"
                );
                if let Some(oracle) = &disabled_guard_oracle {
                    let native = oracle["cases"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|case| {
                            case["source"] == source
                                && case["enabled"] == false
                                && case["queue"] == "drained"
                        })
                        .unwrap();
                    assert_eq!(native["after"]["defending"], true);
                    assert_eq!(native["after"]["tasks"], 0);
                    assert_eq!(native["released"]["protected"], false);
                }
                guard.arena.scene.unload();
                continue;
            }
            assert!(
                guard
                    .advance(0.)
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("EventQueueOverflow")
            );
            assert!(guard.blocked().is_some());
            assert!(!guard.ui.is_open());
            assert!(
                !guard
                    .commands
                    .battle()
                    .timeline()
                    .meter(other_source)
                    .unwrap()
                    .held()
            );
            assert!(
                !guard
                    .commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .defending
            );
            assert!(!guard.select_source(other_source));
            assert!(!guard.select_defend());
            assert!(guard.advance(0.).is_err());
            guard.arena.scene.unload();
            continue;
        }
        if early_ready {
            guard
                .commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(source, 11500, 0, false);
            guard.advance(0.).unwrap();
            assert!(guard.commands.defend_presentation_source(id).is_err());
            assert!(guard.guards[source].is_some());
            assert!(!guard.select_source(source));
            assert!(!guard.ui.is_open());
            assert!(
                !guard
                    .commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .defending
            );
            if let Some(native) = native {
                assert_eq!(native["frames"][2]["actor"]["command_active"], false);
                assert_eq!(native["frames"][2]["actor"]["protected"], true);
                assert_eq!(native["frames"][2]["actor"]["defending"], false);
            }
            ui_frame(&ui_manager, |manager| guard.draw_ui(manager, &models));
            context.context_mut().render();
        }
        entity.update(10.);
        entity.update(0.);
        let before_consume = guard
            .commands
            .battle()
            .actor(source)
            .unwrap()
            .vitals
            .defending;
        assert!(!before_consume);
        if let Some(native) = native_model {
            let produced = native["first_over"].as_u64().unwrap() as usize;
            let consumed = native["activated"].as_u64().unwrap() as usize;
            assert_eq!(consumed, produced + 1);
            assert_eq!(
                native["frames"][produced]["state"]["defending"],
                before_consume
            );
        }
        assert!(guard.advance(0.).unwrap().guards[0].1.activated);
        assert!(
            guard
                .commands
                .battle()
                .actor(source)
                .unwrap()
                .vitals
                .defending
        );
        if let Some(native) = native {
            assert_eq!(native["frames"][6]["actor"]["defending"], true);
            assert_eq!(native["frames"][6]["actor"]["command_active"], !early_ready);
            assert_eq!(
                guard.commands.defend_presentation_source(id).is_ok(),
                !early_ready,
            );
        }
        if let Some(native) = native_model {
            let consumed = native["activated"].as_u64().unwrap() as usize;
            assert_eq!(
                native["frames"][consumed]["state"]["defending"],
                guard
                    .commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .defending
            );
        }
        ui_frame(&ui_manager, |manager| guard.draw_ui(manager, &models));
        context.context_mut().render();
        assert!(guard.advance(0.).unwrap().guards[0].1.finished);
        assert!(guard.guards[source].is_none());
        if let Some(native) = native_model {
            let consumed = native["activated"].as_u64().unwrap() as usize;
            assert_eq!(native["frames"][consumed + 1]["state"]["protected"], false);
        }
        if let Some(native) = native {
            assert_eq!(native["frames"][7]["actor"]["protected"], false);
        }
        assert_eq!(
            RoleController::get_role_controller(entity.clone())
                .unwrap()
                .inner::<RoleController>()
                .active_animation_name(),
            "z141"
        );
        if paused_wheel {
            assert!(guard.commands.battle().timeline().paused());
            assert!(guard.ui.is_open());
            assert!(
                guard
                    .commands
                    .battle()
                    .timeline()
                    .meter(other_source)
                    .unwrap()
                    .held()
            );
            assert_eq!(
                guard
                    .commands
                    .battle()
                    .timeline()
                    .meter(source)
                    .unwrap()
                    .ready,
                guard_ready
            );
            if let Some(oracle) = &frame_oracle {
                let native = oracle["cases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|case| {
                        case["source"] == source && case["paused"] == true && case["rate"] == 1.
                    })
                    .unwrap();
                let frames = native["frames"].as_array().unwrap();
                assert_eq!(frames[1]["state"]["paused"], true);
                assert_eq!(frames[3]["state"]["defending"], true);
                assert_eq!(frames[3]["state"]["tasks"], 0);
                assert_eq!(frames[4]["state"]["protected"], false);
                assert_eq!(
                    frames.last().unwrap()["state"]["ready"],
                    frames[0]["state"]["ready"]
                );
                assert_eq!(frames.last().unwrap()["state"]["groups"], 0);
            }
            guard
                .commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(other_source, 0, 0, false);
            guard.cancel_selection();
            guard.advance(0.).unwrap();
            assert!(!guard.ui.is_open());
            assert!(!guard.commands.battle().timeline().paused());
        }
        if !early_ready {
            guard
                .commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(source, 11500, 0, false);
            guard.advance(0.).unwrap();
            assert!(
                !guard
                    .commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .defending
            );
            assert_eq!(
                RoleController::get_role_controller(entity)
                    .unwrap()
                    .inner::<RoleController>()
                    .active_animation_name(),
                "z04"
            );
        }
        guard.arena.scene.unload();
    }
    let resident_oracle: Option<serde_json::Value> =
        std::env::var("PAL3_GUARD_RESIDENT_INTERRUPTION_ORACLE")
            .ok()
            .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap());
    for source in [0, 4] {
        for overflow in [false, true] {
            let mut guard = Box::new(live_admission_host(assets.clone(), source, 0));
            guard.commands.set_player_manager_slot_for_test(0);
            guard.set_ui_skin(skin.clone(), &models).unwrap();
            assert!(guard.select_source(source) && guard.select_defend());
            guard.advance(0.).unwrap();
            let other = if source == 0 { 4 } else { 0 };
            assert!(guard.select_source(other));
            guard.guards[source]
                .as_mut()
                .unwrap()
                .receive_damage(&guard.commands)
                .unwrap();
            guard.advance(0.).unwrap();
            let entity = guard.arena.actor(source).unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            assert_eq!(role.active_animation_name(), "z05");
            let mesh = role.active_animation();
            let component = mesh.inner::<AnimatedMeshComponent>();
            component.set_animation_events(
                (0..if overflow { 8 } else { 2 })
                    .map(|_| {
                        radiance::components::mesh::event::AnimationEvent::new("over".into(), 0.01)
                    })
                    .collect(),
            );
            entity.update(10.);
            entity.update(0.);
            assert_eq!(component.animation_events_overflowed(), overflow);
            guard.guards[source]
                .as_mut()
                .unwrap()
                .receive_damage(&guard.commands)
                .unwrap();
            guard.advance(0.).unwrap();
            if overflow {
                assert!(component.animation_events_overflowed());
                assert!(
                    guard
                        .advance(0.)
                        .err()
                        .unwrap()
                        .to_string()
                        .contains("EventQueueOverflow")
                );
                assert!(!guard.ui.is_open());
                assert!(
                    !guard
                        .commands
                        .battle()
                        .timeline()
                        .meter(other)
                        .unwrap()
                        .held()
                );
            } else {
                let step = guard.advance(0.).unwrap();
                assert!(
                    step.reactions
                        .iter()
                        .any(|(slot, reaction)| *slot == source && reaction.finished)
                );
                assert!(guard.advance(0.).unwrap().guards[0].1.started);
                assert_eq!(role.active_animation_name(), "z14");
                assert!(
                    !guard
                        .commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .defending
                );
                assert!(guard.ui.is_open());
                assert!(
                    guard
                        .commands
                        .battle()
                        .timeline()
                        .meter(other)
                        .unwrap()
                        .held()
                );
                if let Some(oracle) = &resident_oracle {
                    let native = oracle["repeated"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|case| case["source"] == source && case["retained"] == 2)
                        .unwrap();
                    assert_eq!(native["rewinds"][0]["unread"], 1);
                    assert_eq!(native["plays"][2]["action"], "z14");
                    assert_eq!(native["frames"][4]["state"]["defending"], false);
                }
            }
            guard.arena.scene.unload();
        }
    }
    for source in [0, 4] {
        for invalidation in ["role", "mesh", "unload"] {
            let mut melee = Box::new(live_admission_host(assets.clone(), source, 0));
            melee.set_ui_skin(skin.clone(), &models).unwrap();
            melee.queue_attack(source, 5).unwrap();
            melee.advance(0.).unwrap();
            let other = 4 - source;
            assert!(melee.select_source(other));
            assert!(
                melee
                    .commands
                    .battle()
                    .timeline()
                    .meter(other)
                    .unwrap()
                    .held()
            );
            let entity = melee.arena.actor(source).unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            match invalidation {
                "role" => role.replay_anim(),
                "mesh" => role.active_animation().play(true),
                "unload" => entity.unload(),
                _ => unreachable!(),
            }
            let step = melee.advance(0.).unwrap();
            assert!(
                step.melees
                    .iter()
                    .any(|(slot, step)| *slot == source && step.cancelled)
            );
            assert!(melee.blocked().is_some());
            assert_eq!(melee.ui.selected_source(), None, "{source}/{invalidation}");
            assert!(
                !melee
                    .commands
                    .battle()
                    .timeline()
                    .meter(other)
                    .unwrap()
                    .held()
            );
            assert!(!melee.commands.battle().timeline().running());
            melee.arena.scene.unload();
        }
    }
    for source in [0, 4] {
        let mut fatal = Box::new(live_admission_host_with_hp(assets.clone(), source, 0, 1));
        fatal.set_ui_skin(skin.clone(), &models).unwrap();
        fatal.queue_defend_command(source).unwrap();
        fatal.advance(0.).unwrap();
        let other = 4 - source;
        assert!(fatal.select_source(other));
        while fatal
            .commands
            .battle()
            .actor(source)
            .unwrap()
            .vitals
            .current
            .hp
            > 0
        {
            fatal
                .commands
                .battle_mut_for_test()
                .resolve_physical(5, source)
                .unwrap();
        }
        fatal.receive_damage(source).unwrap();
        assert!(fatal.guards[source].is_none());
        fatal.advance(0.).unwrap();
        assert_eq!(fatal.ui.selected_source(), Some(other));
        assert!(
            fatal
                .commands
                .battle()
                .timeline()
                .meter(other)
                .unwrap()
                .held()
        );
        assert!(fatal.blocked().is_none());
        fatal.arena.scene.unload();
    }
    host.set_ui_skin(skin, &models).unwrap();
    let ui_manager = crate::test_imgui::ui_manager();
    let context = ui_manager.imgui_context();
    context.context_mut().set_ini_filename(None);
    context.context_mut().io_mut().display_size = [800., 600.];
    context.context_mut().fonts().build_rgba32_texture();
    context
        .context_mut()
        .io_mut()
        .add_mouse_pos_event([799., 100.]);
    host.set_turns_allowed(false);
    ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
    context.context_mut().render();
    assert_eq!(host.ui.selected_source(), None);
    assert!(host.ui.take_audio().is_empty());
    host.set_turns_allowed(true);
    ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
    context.context_mut().render();
    assert_eq!(host.ui.selected_source(), None);
    assert!(host.ui.take_audio().is_empty());
    assert!(host.advance(0.).unwrap().ui_command.is_none());
    assert_eq!(host.ui.selected_source(), Some(0));
    for index in 0..2 {
        ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
        context.context_mut().render();
        assert_eq!(host.ui.selected_source(), Some(0));
        assert!(host.commands.battle().timeline().meter(0).unwrap().held());
        assert!(host.commands.ready_actors().any(|slot| slot == 0));
        assert_eq!(
            host.ui
                .take_audio()
                .iter()
                .map(|cue| cue.name.as_str())
                .collect::<Vec<_>>(),
            if index == 0 { vec!["wa003"] } else { vec![] },
        );
        assert!(host.ui.take_pending().is_none());
    }
    for stage in 0..4 {
        for round_limit in [false, true] {
            assert!(host.select_source(0));
            if stage >= 1 {
                assert!(host.ui.open_spells(&host.commands));
            }
            if stage >= 2 {
                assert!(host.ui.begin_spell(&host.commands, 316));
            }
            if stage >= 3 {
                assert!(host.ui.choose_target(&host.commands, 5));
            }
            ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
            context.context_mut().render();
            let resources = host.commands.battle().actor(0).unwrap().vitals.current;
            host.set_turns_allowed(round_limit);
            host.round_limit_reached = round_limit;
            let step = host.advance(0.).unwrap();
            assert!(step.ui_command.is_none());
            assert!(step.casts.is_empty());
            assert_eq!(host.ui.selected_source(), None);
            assert!(!host.commands.battle().timeline().meter(0).unwrap().held());
            assert_eq!(
                host.commands.battle().actor(0).unwrap().vitals.current,
                resources
            );
            assert_eq!(host.commands.battle().party_magic().unwrap(), state.magic());
            host.ui.take_audio();
            host.set_turns_allowed(true);
            host.round_limit_reached = false;
        }
    }
    for unavailable in ["unready", "removed", "busy"] {
        for pending in [false, true] {
            assert!(host.select_source(0));
            assert!(host.ui.open_spells(&host.commands));
            assert!(host.ui.begin_spell(&host.commands, 316));
            if pending {
                assert!(host.ui.choose_target(&host.commands, 5));
            }
            ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
            context.context_mut().render();
            match unavailable {
                "unready" => {
                    host.commands
                        .battle_mut_for_test()
                        .timeline_mut()
                        .reset_progress(0);
                }
                "removed" => {
                    let changed = std::array::from_fn(|slot| {
                        actors[slot].clone().map(|mut actor| {
                            if slot == 0 {
                                actor.vitals.removed = true;
                            }
                            actor
                        })
                    });
                    let mut changed = BattleState::new(changed, Opening::PartyReady, 6, 0)
                        .with_party_magic(state.magic().clone());
                    changed.timeline_mut().hold_actor(0, true);
                    *host.commands.battle_mut_for_test() = changed;
                }
                "busy" => {
                    assert!(host.actor_tasks[0].acquire(9000, true));
                    let task = host.actor_tasks[0]
                        .push(9000, ActorTaskMode::Append, Phase::Reaction(None))
                        .unwrap();
                    host.actor_tasks[0].finish(task).unwrap();
                    assert!(!host.actor_idle()[0]);
                }
                _ => unreachable!(),
            }
            let resources = host.commands.battle().actor(0).unwrap().vitals.current;
            let step = host.advance(0.).unwrap();
            assert!(step.ui_command.is_none());
            assert!(step.casts.is_empty());
            assert_eq!(host.ui.selected_source(), None);
            assert!(!host.commands.battle().timeline().meter(0).unwrap().held());
            assert_eq!(
                host.commands.battle().actor(0).unwrap().vitals.current,
                resources
            );
            assert_eq!(host.commands.battle().party_magic().unwrap(), state.magic());
            if unavailable == "busy" {
                assert_eq!(
                    host.actor_tasks[0].owner(),
                    Some((9000, true)),
                    "selection cancellation must not release another actor-task owner"
                );
                host.actor_tasks[0].release(9000).unwrap();
                assert!(host.actor_idle()[0]);
            }
            host.ui.take_audio();
            host.commands = BattleCommands::new(
                BattleState::new(actors.clone(), Opening::PartyReady, 6, 0)
                    .with_party_magic(state.magic().clone()),
            );
            host.commands.set_running(true);
        }
    }
    for (source, spell, missing_targets) in [(4, false, true), (0, true, true), (0, true, false)] {
        assert!(host.select_source(source));
        assert!(
            host.commands
                .battle()
                .timeline()
                .meter(source)
                .unwrap()
                .held()
        );
        assert!(
            !host
                .commands
                .battle()
                .timeline()
                .meter(4 - source)
                .unwrap()
                .held()
        );
        assert!(if spell {
            host.select_spell_target(316, 5)
        } else {
            host.select_attack_target(5)
        });
        let changed = std::array::from_fn(|slot| {
            actors[slot].clone().map(|mut actor| {
                if missing_targets && slot >= 5 {
                    actor.vitals.removed = true;
                } else if !missing_targets && slot == source {
                    actor.unsupported_equipment = true;
                }
                actor
            })
        });
        let mut changed = BattleState::new(changed, Opening::PartyReady, 6, 0)
            .with_party_magic(state.magic().clone());
        changed.timeline_mut().hold_actor(source, true);
        *host.commands.battle_mut_for_test() = changed;
        let step = host.advance(0.).unwrap();
        assert!(step.ui_command.unwrap().is_err());
        assert!(step.casts.is_empty());
        assert_eq!(host.ui.selected_source(), Some(source));
        assert!(
            host.commands
                .battle()
                .timeline()
                .meter(source)
                .unwrap()
                .held()
        );
        assert!(!host.ui.selecting_scene_target());
        assert!(host.ui.take_pending().is_none());
        assert_eq!(
            host.ui
                .take_audio()
                .iter()
                .map(|cue| cue.name.as_str())
                .collect::<Vec<_>>(),
            if spell { vec!["wa003"] } else { vec![] },
        );
        for index in 0..2 {
            ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
            let mut raw_context = context.context_mut();
            let draw = raw_context.render();
            let [left, top, right, bottom] = if spell {
                super::super::spell_selection::PANEL
            } else {
                super::super::ui_skin::COMMAND_PANEL
            };
            assert!(
                draw.draw_lists()
                    .any(|list| list.vtx_buffer().windows(4).any(|quad| {
                        quad.iter().map(|vertex| vertex.pos).eq([
                            [left, top],
                            [right, top],
                            [right, bottom],
                            [left, bottom],
                        ])
                    }))
            );
            assert_eq!(host.ui.selected_source(), Some(source));
            assert_eq!(
                host.ui
                    .take_audio()
                    .iter()
                    .map(|cue| cue.name.as_str())
                    .collect::<Vec<_>>(),
                if !spell && index == 0 {
                    vec!["wa003"]
                } else {
                    vec![]
                },
            );
        }
        assert!(host.commands.ready_actors().any(|slot| slot == source));
        assert_eq!(
            host.commands
                .battle()
                .actor(source)
                .unwrap()
                .vitals
                .current
                .mp,
            actors[source].as_ref().unwrap().vitals.current.mp,
        );
        assert_eq!(host.commands.battle().party_magic().unwrap(), state.magic());
        host.commands = BattleCommands::new(
            BattleState::new(actors.clone(), Opening::PartyReady, 6, 0)
                .with_party_magic(state.magic().clone()),
        );
        host.commands.set_running(true);
        host.cancel_selection();
    }
    assert!(host.select_source(0));
    host.set_turns_allowed(false);
    ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
    context.context_mut().render();
    assert_eq!(host.ui.selected_source(), None);
    assert!(!host.commands.battle().timeline().meter(0).unwrap().held());
    host.set_turns_allowed(true);
    assert!(host.select_source(0));
    assert!(host.ui.open_spells(&host.commands));
    assert!(host.ui.begin_spell(&host.commands, 316));
    assert_eq!(
        host.ui.selected_scene_actors(&host.commands),
        std::array::from_fn(|slot| [5, 10].contains(&slot)),
    );
    for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
        context.context_mut().io_mut().display_size = size;
        context
            .context_mut()
            .io_mut()
            .add_mouse_pos_event([size[0] - 1., size[1] - 1.]);
        super::super::camera::configure_projection(
            &mut host.arena.scene.camera_mut(),
            size[0] / size[1],
        )
        .unwrap();
        ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
        let mut raw_context = context.context_mut();
        let draw = raw_context.render();
        let mut labels = Vec::new();
        for slot in [5, 10] {
            let actor = host.commands.battle().actor(slot).unwrap();
            let anchor = host.arena.label_anchor(slot, actor.role_id).unwrap();
            let (text, baseline) = host
                .ui
                .scene_label(
                    &host.commands,
                    &host.arena.scene.camera(),
                    size,
                    slot,
                    anchor,
                )
                .unwrap();
            assert_eq!(text, format!("1/{}", actor.vitals.maximum.hp));
            assert!(
                draw.draw_lists()
                    .any(|list| list.vtx_buffer().iter().any(|vertex| {
                        vertex.col == [255; 4]
                            && vertex.pos[0] >= baseline[0] as f32
                            && vertex.pos[0] < baseline[0] as f32 + 10. * text.len() as f32
                            && vertex.pos[1] >= baseline[1] as f32 - 20.
                            && vertex.pos[1] <= baseline[1] as f32
                    })),
                "group target {slot} label missing at {size:?}"
            );
            labels.push(baseline);
        }
        assert_ne!(labels[0], labels[1]);
        assert!(host.ui.take_pending().is_none());
        assert!(host.commands.ready_actors().any(|slot| slot == 0));
    }
    drop(context);
    // This single-cast control supplies no input for another ready party source.
    host.time = host.commands.battle().timeline().time();
    host.enable_trial_casting(&assets).unwrap();
    assert!(
        host.commands
            .battle_mut_for_test()
            .timeline_mut()
            .set_progress(4, 0, 0, false)
    );
    assert!(host.select_spell_target(316, 5));
    assert!(!host.select_spell_target(316, 5));
    let mp = host.commands.battle().actor(0).unwrap().vitals.current.mp;
    let hp = host.commands.battle().actor(5).unwrap().vitals.current.hp;
    let mut effects = 0;
    let mut animated = false;
    let mut admitted = false;
    for _ in 0..1800 {
        let step = host.advance(1. / 60.).unwrap();
        if let Some(result) = step.ui_command {
            assert!(result.is_ok(), "{result:?}");
            admitted = true;
        }
        for (source, cast) in step.casts {
            assert_eq!(source, 0);
            animated |= cast.animation_started;
            effects += usize::from(
                cast.callback
                    .is_some_and(|callback| callback.effect.is_some()),
            );
            if cast.animation_started {
                let controller =
                    RoleController::get_role_controller(host.arena.actor(0).unwrap()).unwrap();
                assert_eq!(
                    controller.inner::<RoleController>().active_animation_name(),
                    "z06"
                );
            }
        }
        host.arena.scene.update(1. / 60.);
        if admitted && !host.has_pending_presentations() {
            break;
        }
    }
    assert!(admitted && animated);
    assert!(!host.has_pending_presentations());
    assert_eq!(effects, 1);
    assert_eq!(
        host.commands.battle().actor(0).unwrap().vitals.current.mp,
        mp - data.magic(316).unwrap().mp_cost
    );
    assert!(host.commands.battle().actor(5).unwrap().vitals.current.hp < hp);
    assert_eq!(
        host.commands
            .battle()
            .party_magic()
            .unwrap()
            .progress(0, 316)
            .unwrap()
            .uses,
        1
    );
    assert_eq!(
        host.commands.battle().actor(10).unwrap().vitals.current.hp,
        0
    );
    assert_eq!(state.magic().progress(0, 316).unwrap().uses, 0);
    let mut terminal = BattleTerminal::new(BattleSettings::default());
    assert_eq!(
        terminal.select(
            host.commands.battle(),
            TerminalSignals {
                rounds: host.commands.rounds(),
                blocking_hit_group: host.trial_terminal_blocked(),
                victory_group_active: false,
                active_presentations: 0,
            }
        ),
        Some(TerminalPhase::Victory)
    );
    BattleSettlement::prepare(
        host.commands.battle(),
        &state,
        &data,
        BattleOutcome::Victory,
        true,
    )
    .unwrap()
    .commit(&mut state)
    .unwrap();
    let restored: PersistentState =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    assert_eq!(restored.magic(), state.magic());
    assert_eq!(restored.magic().progress(0, 316).unwrap().uses, 1);
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires original assets via PAL3_ASSET_PATH"]
fn shipped_blank_wheel_input_preserves_source_hold_without_dispatch_or_entry_replay() {
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        match slot {
            0 => "101",
            4 => "102",
            _ => "B06",
        }
        .to_owned()
    });
    for source in [0, 4] {
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            let mut wheel = Box::new(live_admission_host(assets.clone(), source, 0));
            wheel.set_ui_skin(skin.clone(), &models).unwrap();
            assert!(wheel.select_source(source));
            let resources = wheel
                .commands
                .battle()
                .actor(source)
                .unwrap()
                .vitals
                .current;
            let ui_manager = crate::test_imgui::ui_manager();
            let context = ui_manager.imgui_context();
            context.context_mut().set_ini_filename(None);
            context.context_mut().io_mut().display_size = size;
            context
                .context_mut()
                .io_mut()
                .config_input_trickle_event_queue = false;
            context.context_mut().fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            context.context_mut().io_mut().add_mouse_pos_event([
                ((size[0] - 800. * scale) / 2. + 10. * scale).floor() + 208. * scale,
                ((size[1] - 600. * scale) / 2. + 225. * scale).floor() + 30. * scale,
            ]);
            for down in [false, true, true, false, false, true, false, false] {
                context
                    .context_mut()
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, down);
                ui_frame(&ui_manager, |manager| wheel.draw_ui(manager, &models));
                context.context_mut().render();
                assert_eq!(wheel.ui.selected_source(), Some(source));
                assert!(
                    wheel
                        .commands
                        .battle()
                        .timeline()
                        .meter(source)
                        .unwrap()
                        .held()
                );
                let step = wheel.advance(0.).unwrap();
                assert!(step.ui_command.is_none());
                assert!(step.melees.is_empty() && step.guards.is_empty() && step.casts.is_empty());
                assert_eq!(
                    wheel
                        .commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .current,
                    resources
                );
                assert!(wheel.blocked().is_none());
            }
            assert_eq!(
                wheel.ui.take_audio(),
                [super::super::audio_playback::AudioCue {
                    name: "wa003".into()
                }]
            );
            wheel.arena.scene.unload();
        }
    }
}

#[test]
#[ignore = "requires original assets via PAL3_ASSET_PATH"]
fn shipped_live_ui_revalidates_target_invulnerability_before_admission() {
    let assets = Rc::new(AssetManager::new(
        Rc::new(crate::openpal3::scene::mechanism_tests::UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let mut host = Box::new(live_admission_host(assets, 0, 0));
    assert!(host.select_source(0));
    assert!(!host.commands.battle().timeline().meter(0).unwrap().held());
    assert!(host.select_attack_target(5));
    let actors = std::array::from_fn(|slot| {
        host.commands
            .battle()
            .actor(slot)
            .cloned()
            .map(|mut actor| {
                if slot == 5 {
                    actor.vitals.invulnerable = true;
                }
                actor
            })
    });
    host.commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
    host.commands.set_running(true);
    let step = host.advance(0.).unwrap();
    assert_eq!(
        step.ui_command,
        Some(Err(CommandError::Attack(
            super::super::battle::AttackError::InvalidTarget
        )))
    );
    assert!(!step.melees.iter().any(|(slot, _)| *slot == 0));
    assert!(host.commands.ready_actors().any(|slot| slot == 0));
    assert!(!host.command_ui().is_open());
    assert!(host.select_source(0));
    assert!(!host.select_attack_target(5));
    host.cancel_selection();
    assert!(
        host.queue_attack(0, 5).is_ok(),
        "system admission still supports invulnerable targets"
    );
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; real actors and physical UI, not native GPU"]
fn shipped_spell_target_frames_defer_owned_cast_and_repaint_cancel() {
    use crate::openpal3::states::magic::MagicState;
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        match slot {
            0 => "101",
            4 => "102",
            _ => "B06",
        }
        .to_owned()
    });
    for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
        for source in [0, 4] {
            'variants: for (canceled, other_ready, rank, manager_slot, fault) in [
                (false, false, 0, 0, None),
                (false, true, 0, 0, None),
                (true, true, 0, 0, None),
                (false, false, 3, 0, None),
                (false, true, 3, 0, None),
                (false, false, 0, 1, None),
                (false, true, 0, 1, None),
                (true, true, 0, 1, None),
                (false, false, 3, 1, None),
                (false, true, 3, 1, None),
                (false, false, 0, 1, Some((2, true))),
                (false, false, 0, 1, Some((2, false))),
                (false, false, 0, 1, Some((3, true))),
                (false, false, 0, 1, Some((3, false))),
            ] {
                let other = if source == 0 { 4 } else { 0 };
                let spell = if source == 0 { 316 } else { 321 };
                let mut host = casting_host(assets.clone(), source);
                host.time = 0.;
                let mut magic = MagicState::default();
                assert!(magic.learn(source as i32, spell, &assets.stats_data()));
                let mut value = serde_json::to_value(&magic).unwrap();
                value["learned"][source][spell.to_string()]["level"] = rank.into();
                magic = serde_json::from_value(value).unwrap();
                let actors =
                    std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
                let mut battle =
                    BattleState::new(actors, Opening::PartyReady, 6, 0).with_party_magic(magic);
                if !other_ready {
                    assert!(battle.timeline_mut().set_progress(other, 0, 0, false));
                }
                host.commands = BattleCommands::new(battle);
                if manager_slot == 0 {
                    host.commands.set_player_manager_slot_for_test(0);
                }
                host.commands.set_running(true);
                host.enable_trial_casting(&assets).unwrap();
                host.set_ui_skin(skin.clone(), &models).unwrap();
                assert!(host.select_source(source));
                assert!(host.ui.open_spells(&host.commands));
                let scale = (size[0] / 800.0_f32).min(size[1] / 600.);
                let canvas = [(size[0] - 800. * scale) / 2., (size[1] - 600. * scale) / 2.];
                let ui_manager = crate::test_imgui::ui_manager();
                let context = ui_manager.imgui_context();
                context.context_mut().set_ini_filename(None);
                context.context_mut().io_mut().display_size = size;
                context.context_mut().io_mut().delta_time = 0.016;
                context
                    .context_mut()
                    .io_mut()
                    .config_input_trickle_event_queue = false;
                context.context_mut().fonts().build_rgba32_texture();
                if source == 4 {
                    context
                        .context_mut()
                        .io_mut()
                        .add_mouse_pos_event([canvas[0] + 186. * scale, canvas[1] + 321. * scale]);
                    for frame in 0..13 {
                        context.context_mut().io_mut().add_mouse_button_event(
                            imgui::MouseButton::Left,
                            frame == 1 || frame == 2,
                        );
                        ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                        context.context_mut().render();
                        assert!(host.ui.take_pending().is_none());
                    }
                }
                context
                    .context_mut()
                    .io_mut()
                    .add_mouse_pos_event([canvas[0] + 141. * scale, canvas[1] + 366. * scale]);
                for (frame, down) in [false, true, true, false, false].into_iter().enumerate() {
                    context
                        .context_mut()
                        .io_mut()
                        .add_mouse_button_event(imgui::MouseButton::Left, down);
                    ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                    context.context_mut().render();
                    if frame == 2 || frame == 3 {
                        assert_eq!(
                            host.ui.selected_scene_actors(&host.commands),
                            [false; ACTOR_SLOTS]
                        );
                        assert!(host.ui.selected_scene_labels(&host.commands)[source]);
                    }
                    if frame == 4 {
                        assert_eq!(
                            host.ui.selected_scene_actors(&host.commands),
                            std::array::from_fn(|slot| [5, 10].contains(&slot))
                        );
                    }
                    assert!(host.ui.take_pending().is_none());
                }
                let target_dead = manager_slot == 1 && other_ready;
                if target_dead {
                    let hp = host.commands.battle().actor(10).unwrap().vitals.current.hp;
                    let target = host
                        .commands
                        .battle_mut_for_test()
                        .actor_mut_for_test(10)
                        .unwrap();
                    target.vitals.enabled = false;
                    target.vitals.current.hp = 0;
                    ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                    context.context_mut().render();
                    assert_eq!(
                        host.ui.selected_scene_actors(&host.commands),
                        std::array::from_fn(|slot| slot == 5)
                    );
                    assert!(host.ui.take_pending().is_none());
                    if canceled {
                        let target = host
                            .commands
                            .battle_mut_for_test()
                            .actor_mut_for_test(10)
                            .unwrap();
                        target.vitals.enabled = true;
                        target.vitals.current.hp = hp;
                        ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                        context.context_mut().render();
                        assert_eq!(
                            host.ui.selected_scene_actors(&host.commands),
                            std::array::from_fn(|slot| [5, 10].contains(&slot))
                        );
                    }
                }
                context
                    .context_mut()
                    .io_mut()
                    .add_mouse_pos_event([size[0] - 1., 100.]);
                for frame in 0..4 {
                    context.context_mut().io_mut().add_mouse_button_event(
                        if canceled {
                            imgui::MouseButton::Right
                        } else {
                            imgui::MouseButton::Left
                        },
                        frame == 1 || frame == 2,
                    );
                    ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                    let mut raw_context = context.context_mut();
                    let draw = raw_context.render();
                    if let Some((_, source_lost)) = fault.filter(|(at, _)| *at == frame) {
                        let time = host.time;
                        let clock = host.commands.battle().timeline().time();
                        let magic = host.commands.battle().party_magic().unwrap().clone();
                        let rng = *host.commands.battle().rng();
                        host.arena
                            .actor(if source_lost { source } else { 10 })
                            .unwrap()
                            .unload();
                        assert!(host.advance(0.016).is_err());
                        assert_eq!(host.time, time);
                        assert_eq!(host.commands.battle().timeline().time(), clock);
                        assert!(host.blocked().is_some());
                        assert!(host.queued[source].is_none());
                        assert!(host.casts[source].is_none());
                        assert_eq!(host.commands.battle().party_magic().unwrap(), &magic);
                        assert_eq!(*host.commands.battle().rng(), rng);
                        assert_eq!(
                            host.commands
                                .battle()
                                .actor(source)
                                .unwrap()
                                .vitals
                                .current
                                .mp,
                            10000
                        );
                        host.arena.scene.unload();
                        continue 'variants;
                    }
                    if frame == 2 {
                        assert_eq!(
                            host.ui.selected_scene_labels(&host.commands),
                            [false; ACTOR_SLOTS]
                        );
                        assert!(host.advance(0.).unwrap().ui_command.is_none());
                        assert!(host.casts[source].is_none());
                        assert_eq!(
                            host.commands
                                .battle()
                                .actor(source)
                                .unwrap()
                                .vitals
                                .current
                                .mp,
                            10000
                        );
                    }
                    if frame == 3 && canceled {
                        let origin =
                            [canvas[0] + 2. * scale, canvas[1] + 278. * scale].map(f32::floor);
                        assert!(draw.draw_lists().any(|list| {
                            list.vtx_buffer().iter().any(|vertex| {
                                (vertex.pos[0] - origin[0]).abs() < 0.1
                                    && (vertex.pos[1] - origin[1]).abs() < 0.1
                            })
                        }));
                        assert!(host.ui.selected_scene_labels(&host.commands)[source]);
                    }
                }
                let step = host.advance(0.016).unwrap();
                if canceled {
                    assert!(step.ui_command.is_none());
                    assert!(host.casts[source].is_none());
                    assert!(
                        host.commands
                            .battle()
                            .timeline()
                            .meter(source)
                            .unwrap()
                            .held()
                    );
                } else {
                    let id = step.ui_command.unwrap().unwrap();
                    assert_eq!(host.commands.spell_action(id).unwrap(), (source, spell));
                    assert_eq!(
                        host.commands.command_targets(id).unwrap(),
                        std::array::from_fn(|slot| slot == 5 || (slot == 10 && !target_dead))
                    );
                    if manager_slot == 1 {
                        let meter = host.commands.battle().timeline().meter(source).unwrap();
                        assert_eq!(
                            (meter.ready, meter.action, meter.preparing, meter.held()),
                            (11500, 0, false, true),
                        );
                        assert!(host.casts[source].is_none());
                        ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                        context.context_mut().render();
                        assert_eq!(host.ui.selected_source(), None);
                        assert!(host.advance(0.016).unwrap().ui_command.is_none());
                    }
                    if rank == 3 {
                        let meter = host.commands.battle().timeline().meter(source).unwrap();
                        assert_eq!(
                            (meter.ready, meter.action, meter.preparing, meter.held()),
                            (0, 0, false, true),
                            "instant cast initialization holds the source and resets both meters"
                        );
                        assert!(host.casts[source].is_some());
                        ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                        context.context_mut().render();
                        let selected = (manager_slot == 1 && other_ready).then_some(other);
                        assert_eq!(host.ui.selected_source(), selected);
                        assert_eq!(
                            host.ui.selected_scene_labels(&host.commands),
                            std::array::from_fn(|slot| selected == Some(slot))
                        );
                        assert_eq!(
                            host.commands.battle().timeline().paused(),
                            selected.is_some()
                        );
                        assert_eq!(
                            host.commands
                                .battle()
                                .timeline()
                                .meter(other)
                                .unwrap()
                                .held(),
                            selected.is_some()
                        );
                        assert!(host.ui.take_pending().is_none());
                        assert!(host.advance(0.016).unwrap().ui_command.is_none());
                        assert_eq!(host.ui.selected_source(), other_ready.then_some(other));
                        assert_eq!(host.commands.battle().timeline().paused(), other_ready);
                        assert!(host.casts[source].is_some());
                        host.arena.scene.unload();
                        continue;
                    }
                    assert!(
                        host.commands
                            .battle()
                            .timeline()
                            .meter(source)
                            .unwrap()
                            .preparing
                    );
                    assert!(
                        !host
                            .commands
                            .battle()
                            .timeline()
                            .meter(source)
                            .unwrap()
                            .held()
                    );
                    let action = host
                        .commands
                        .battle()
                        .timeline()
                        .meter(source)
                        .unwrap()
                        .action;
                    assert_eq!(action == 0, manager_slot == 1 && other_ready);
                    for _ in 0..2 {
                        ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                        context.context_mut().render();
                        assert_eq!(
                            host.ui.selected_source(),
                            (manager_slot == 1 && other_ready).then_some(other),
                            "consuming the command cannot rescan another ready source"
                        );
                        assert_eq!(
                            host.commands
                                .battle()
                                .timeline()
                                .meter(other)
                                .unwrap()
                                .held(),
                            manager_slot == 1 && other_ready,
                        );
                    }
                    assert!(host.advance(0.016).unwrap().ui_command.is_none());
                    let next_action = host
                        .commands
                        .battle()
                        .timeline()
                        .meter(source)
                        .unwrap()
                        .action;
                    if other_ready {
                        assert_eq!(
                            next_action, action,
                            "the new source must pause preparation before this update's meter tick"
                        );
                    } else {
                        assert!(next_action > action);
                    }
                    assert_eq!(host.ui.selected_source(), other_ready.then_some(other));
                    assert_eq!(host.commands.battle().timeline().paused(), other_ready);
                    ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                    context.context_mut().render();
                    assert_eq!(host.ui.selected_source(), other_ready.then_some(other));
                    assert_eq!(
                        host.commands
                            .battle()
                            .timeline()
                            .meter(other)
                            .unwrap()
                            .held(),
                        other_ready
                    );
                }
                host.arena.scene.unload();
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; real guard/cast actors and CPU host, not native GPU"]
fn shipped_guard_retirement_defers_only_an_earlier_spell_cast() {
    use crate::openpal3::states::magic::MagicState;

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for source in [0, 4] {
        for rank in [0, 3] {
            for expire_guard in [false, true] {
                let mut host = casting_host(assets.clone(), source);
                host.time = 0.;
                let other = if source == 0 { 4 } else { 0 };
                let spell = if source == 0 { 316 } else { 321 };
                let mut magic = MagicState::default();
                assert!(magic.learn(source as i32, spell, &assets.stats_data()));
                let mut value = serde_json::to_value(&magic).unwrap();
                value["learned"][source][spell.to_string()]["level"] = rank.into();
                let actors =
                    std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
                host.commands = BattleCommands::new(
                    BattleState::new(actors, Opening::PartyReady, 6, 0)
                        .with_party_magic(serde_json::from_value(value).unwrap()),
                );
                host.commands.set_running(true);
                host.enable_trial_casting(&assets).unwrap();
                host.queue_defend_command(other).unwrap();
                host.advance(0.).unwrap();
                assert!(host.guards[other].is_some());
                let targets = super::super::spell_selection::targets(
                    host.commands.battle(),
                    assets.stats_data().magic(spell).unwrap().target_mode,
                    5,
                )
                .unwrap();
                let id = host
                    .queue_player_spell_command(source, spell, targets)
                    .unwrap();
                if rank == 0 {
                    host.advance(0.).unwrap();
                    assert!(host.casts[source].is_none());
                    host.commands
                        .battle_mut_for_test()
                        .timeline_mut()
                        .set_progress(source, 0, super::super::timeline::READY_THRESHOLD, true);
                }
                // Exercise the host's real guard-expiry path without
                // manufacturing another command update before this one.
                host.turns_allowed = !expire_guard;
                host.advance(0.016).unwrap();
                assert_eq!(host.casts[source].is_some(), !expire_guard);
                if expire_guard {
                    assert_eq!(host.queued[source], Some(id));
                    assert_eq!(
                        RoleController::get_role_controller(host.arena.actor(source).unwrap())
                            .unwrap()
                            .inner::<RoleController>()
                            .active_animation_name(),
                        "z04",
                    );
                    assert!(host.preparation_idle_playback[source].is_none());
                    let meter = host.commands.battle().timeline().meter(source).unwrap();
                    assert_eq!(
                        (meter.ready, meter.action, meter.preparing, meter.held()),
                        (0, super::super::timeline::READY_THRESHOLD, true, false)
                    );
                    host.advance(0.016).unwrap();
                }
                assert!(host.casts[source].is_some());
                assert_eq!(host.queued[source], None);
                let meter = host.commands.battle().timeline().meter(source).unwrap();
                assert_eq!(
                    (meter.ready, meter.action, meter.preparing, meter.held()),
                    (0, 0, false, true)
                );
                host.arena.scene.unload();
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_COMBINED_ACTION_ORACLE"]
fn shipped_combined_attack_stays_gated_in_the_physical_wheel_and_core() {
    use super::super::ui_skin::BattleUiSkin;
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let data = assets.stats_data();
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_COMBINED_ACTION_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let controls = native["controls"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|case| case["candidate"] == 508 && case["action"] == 0)
        .collect::<Vec<_>>();
    assert_eq!(controls.len(), 20);
    let base = live_admission_host(assets.clone(), 0, 0);
    let battle = |case: &serde_json::Value| {
        let actors = std::array::from_fn(|slot| {
            if slot >= 5 {
                return base.commands.battle().actor(slot).cloned();
            }
            let expected = &case["actors"][slot];
            if expected["present"] != true {
                return None;
            }
            let mut actor = base.commands.battle().actor(0).unwrap().clone();
            actor.role_id = Some(expected["role"].as_u64().unwrap() as u32);
            actor.formation = expected["formation"].as_i64().unwrap() as i32;
            actor.weapon_subtype = expected["weapon"].as_u64().unwrap() as u8;
            actor.poison.active = std::array::from_fn(|i| expected["poison"][i] == true);
            let conditions = expected["conditions"].as_array().unwrap();
            actor.stat_modifiers.active = std::array::from_fn(|i| conditions[5 + i] == true);
            actor.cannot_evade = conditions[13] == true;
            actor.double_damage = conditions[18] == true;
            actor.reflect = conditions[19] == true;
            actor.physical_barrier = conditions[20] == true;
            actor.magic_barrier = conditions[21] == true;
            actor.vitals.invulnerable = conditions[22] == true;
            actor.seed_terminal_conditions(conditions[23] == true, conditions[24] == true);
            actor.poison_immune = conditions[25] == true;
            actor.vitals.enabled = expected["alive"] == true;
            if !actor.vitals.enabled {
                actor.vitals.current.hp = 0;
            }
            Some(actor)
        });
        BattleState::new(actors, Opening::PartyReady, 1, 0).with_combined_actions(&data)
    };
    for case in native["controls"].as_array().unwrap() {
        assert_eq!(
            battle(case).unsupported_action_redirect(
                case["source"].as_u64().unwrap() as usize,
                case["action"].as_u64().unwrap() as u32,
            ),
            (case["eligible"] == true).then_some(case["candidate"].as_u64().unwrap() as u32),
            "{case}"
        );
    }
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| if slot < 5 { "101" } else { "B06" }.to_owned());
    for case in controls
        .iter()
        .filter(|case| case["kind"] == "eligible" || case["kind"] == "wrong-condition")
    {
        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
            let mut host = Box::new(live_admission_host(assets.clone(), 0, 0));
            host.commands = BattleCommands::new(battle(case));
            host.commands.set_running(true);
            host.ui
                .set_skin(skin.clone(), &host.commands, &models)
                .unwrap();
            assert!(host.select_source(0));
            let ui_manager = crate::test_imgui::ui_manager();
            let context = ui_manager.imgui_context();
            context.context_mut().set_ini_filename(None);
            context.context_mut().io_mut().display_size = size;
            context.context_mut().io_mut().delta_time = 0.016;
            context
                .context_mut()
                .io_mut()
                .config_input_trickle_event_queue = false;
            context.context_mut().fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            let origin = [
                ((size[0] - 800. * scale) / 2. + 10. * scale).floor(),
                ((size[1] - 600. * scale) / 2. + 225. * scale).floor(),
            ];
            for frame in 0..7 {
                context.context_mut().io_mut().mouse_pos =
                    [origin[0] + 76. * scale, origin[1] + 179. * scale];
                context.context_mut().io_mut().mouse_down[0] = (1..=2).contains(&frame);
                ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                context.context_mut().render();
                assert!(host.ui.take_pending().is_none());
            }
            let eligible = case["eligible"] == true;
            assert!(host.ui.selecting_scene_target());
            let result = host
                .commands
                .queue_attack_with_markers(0, 5, AttackMarkers::NATIVE);
            assert!(result.is_ok());
            let meter = host.commands.battle().timeline().meter(0).unwrap();
            assert_eq!((meter.ready, meter.action, meter.held()), (11500, 0, true));
            assert!(host.melees.iter().all(Option::is_none));
            assert_eq!(
                host.commands.battle().actor(5).unwrap().vitals.current.hp,
                10000
            );
            let id = result.unwrap();
            let events = host.commands.advance_to(0.).unwrap();
            if eligible {
                assert_eq!(
                    events,
                    vec![CommandEvent::CombinedReady {
                        id,
                        source: 0,
                        combined_id: 508,
                    }]
                );
            } else {
                assert!(matches!(
                    events.as_slice(),
                    [CommandEvent::Started { id: started, .. }] if *started == id
                ));
            }
        }
    }
}

#[test]
#[ignore = "requires original assets via PAL3_ASSET_PATH"]
fn shipped_scene_clicks_use_active_actor_boxes_and_defer_last_eligible_overlap() {
    use super::super::ui_skin::BattleUiSkin;
    use crate::openpal3::scene::mechanism_tests::UnusedFactory;
    use radiance::math::{Mat44, Vec3};
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        if slot == 0 {
            "101"
        } else if slot == 4 {
            "102"
        } else {
            "B06"
        }
        .to_owned()
    });
    for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
        'variants: for (source, invulnerable, other_ready, manager_slot, fatal_at) in [
            (0, false, false, 0, None),
            (0, false, true, 0, None),
            (0, true, false, 0, None),
            (0, true, true, 0, None),
            (4, false, false, 0, None),
            (4, false, true, 0, None),
            (4, true, false, 0, None),
            (4, true, true, 0, None),
            (0, false, false, 1, None),
            (0, false, true, 1, None),
            (0, true, false, 1, None),
            (0, true, true, 1, None),
            (4, false, false, 1, None),
            (4, false, true, 1, None),
            (4, true, false, 1, None),
            (4, true, true, 1, None),
            (0, false, false, 1, Some((2, false))),
            (0, false, true, 1, Some((2, false))),
            (4, false, false, 1, Some((2, false))),
            (4, false, true, 1, Some((2, false))),
            (0, false, false, 1, Some((3, false))),
            (0, false, true, 1, Some((3, false))),
            (4, false, false, 1, Some((3, false))),
            (4, false, true, 1, Some((3, false))),
            (0, false, false, 1, Some((2, true))),
            (0, false, true, 1, Some((2, true))),
            (4, false, false, 1, Some((2, true))),
            (4, false, true, 1, Some((2, true))),
            (0, false, false, 1, Some((3, true))),
            (0, false, true, 1, Some((3, true))),
            (4, false, false, 1, Some((3, true))),
            (4, false, true, 1, Some((3, true))),
        ] {
            let other = if source == 0 { 4 } else { 0 };
            let mut host = Box::new(live_admission_host(assets.clone(), source, 0));
            if invulnerable {
                let actors = std::array::from_fn(|slot| {
                    host.commands
                        .battle()
                        .actor(slot)
                        .cloned()
                        .map(|mut actor| {
                            if slot == 10 {
                                actor.vitals.invulnerable = true;
                            }
                            actor
                        })
                });
                host.commands =
                    BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
                host.commands.set_running(true);
            }
            if manager_slot == 0 {
                host.commands.set_player_manager_slot_for_test(0);
            }
            if !other_ready {
                host.commands
                    .battle_mut_for_test()
                    .timeline_mut()
                    .set_progress(other, 0, 0, false);
            }
            super::super::camera::configure_projection(
                &mut host.arena.scene.camera_mut(),
                size[0] / size[1],
            )
            .unwrap();
            let entity = host.arena.actor(5).unwrap();
            let position = entity.transform().borrow().position();
            let role = RoleController::get_role_controller(entity.clone()).unwrap();
            let (min, max) = role.inner::<RoleController>().collision_bounds().unwrap();
            let center = Vec3::new(
                (min.x + max.x) * 0.5 + 2.,
                (min.y + max.y) * 0.5 - 1.,
                (min.z + max.z) * 0.5,
            );
            let world = Vec3::crossed_mat(&center, entity.transform().borrow().matrix());
            let camera_position = host.arena.scene.camera().transform().position();
            let direction = Vec3::normalized(&Vec3::sub(&world, &camera_position));
            let enemy_rest = host
                .arena
                .actor(10)
                .unwrap()
                .transform()
                .borrow()
                .position();
            host.arena
                .actor(10)
                .unwrap()
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(
                    position.x + direction.x * 100.,
                    position.y + direction.y * 100.,
                    position.z + direction.z * 100.,
                ));
            let mouse = {
                let camera = host.arena.scene.camera();
                let eye = Vec3::crossed_mat(&world, &Mat44::inversed(camera.transform().matrix()));
                let projection = camera.projection_matrix();
                [
                    (1. + projection[0][0] * eye.x / -eye.z) * size[0] * 0.5,
                    (1. - projection[1][1] * eye.y / -eye.z) * size[1] * 0.5,
                ]
            };
            assert!(
                mouse[0] > 0. && mouse[0] < size[0] && mouse[1] > 0. && mouse[1] < size[1],
                "{mouse:?}"
            );
            host.set_ui_skin(skin.clone(), &models).unwrap();
            assert!(host.select_source(source));
            let source_actor = host.commands.battle().actor(source).unwrap();
            let anchor = host
                .arena
                .label_anchor(source, source_actor.role_id)
                .unwrap();
            let (source_text, source_label_position) = host
                .ui
                .scene_label(
                    &host.commands,
                    &host.arena.scene.camera(),
                    size,
                    source,
                    anchor,
                )
                .unwrap();
            assert_eq!(
                source_text,
                format!(
                    "{}/{}",
                    source_actor.vitals.current.hp, source_actor.vitals.maximum.hp
                ),
            );
            let ui_manager = crate::test_imgui::ui_manager();
            let context = ui_manager.imgui_context();
            context.context_mut().set_ini_filename(None);
            context.context_mut().io_mut().display_size = size;
            context
                .context_mut()
                .io_mut()
                .config_input_trickle_event_queue = false;
            context.context_mut().fonts().build_rgba32_texture();
            let scale = (size[0] / 800.).min(size[1] / 600.);
            context.context_mut().io_mut().add_mouse_pos_event([
                ((size[0] - 800. * scale) / 2. + 10. * scale).floor() + 76. * scale,
                ((size[1] - 600. * scale) / 2. + 225. * scale).floor() + 179. * scale,
            ]);
            for (index, down) in [false, true, true, false, false, false, false]
                .into_iter()
                .enumerate()
            {
                context
                    .context_mut()
                    .io_mut()
                    .add_mouse_button_event(imgui::MouseButton::Left, down);
                ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                let mut raw_context = context.context_mut();
                let draw = raw_context.render();
                if index == 5 {
                    assert_eq!(
                        host.ui.selected_scene_actors(&host.commands),
                        [false; ACTOR_SLOTS]
                    );
                    assert!(host.ui.selected_scene_labels(&host.commands)[source]);
                    let [x, y] = source_label_position.map(|value| value as f32);
                    assert!(
                        draw.draw_lists().any(|list| {
                            list.vtx_buffer().iter().any(|vertex| {
                                vertex.col == [255; 4]
                                    && vertex.pos[0] >= x
                                    && vertex.pos[0] <= x + source_text.len() as f32 * 10.
                                    && vertex.pos[1] >= y - 20.
                                    && vertex.pos[1] <= y
                            })
                        }),
                        "opening source label must paint without model112 selection"
                    );
                }
                assert!(host.ui.take_pending().is_none());
            }
            if !invulnerable {
                context.context_mut().io_mut().add_mouse_pos_event(mouse);
                ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                context.context_mut().render();
                assert!(host.ui.selected_scene_actors(&host.commands)[10]);
                let empty_mouse = [size[0] - 1., 0.];
                let hits = host.arena.target_hits(size, empty_mouse);
                assert!(!hits[5] && !hits[10]);
                context
                    .context_mut()
                    .io_mut()
                    .add_mouse_pos_event(empty_mouse);
                let hp = host.commands.battle().actor(10).unwrap().vitals.current.hp;
                let target = host
                    .commands
                    .battle_mut_for_test()
                    .actor_mut_for_test(10)
                    .unwrap();
                target.vitals.enabled = false;
                target.vitals.current.hp = 0;
                ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                context.context_mut().render();
                assert_eq!(
                    host.ui.selected_scene_actors(&host.commands),
                    [false; ACTOR_SLOTS]
                );
                assert_eq!(
                    host.ui.selected_scene_labels(&host.commands),
                    [false; ACTOR_SLOTS]
                );
                ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                context.context_mut().render();
                assert!(host.ui.selected_scene_actors(&host.commands)[5]);
                let target = host
                    .commands
                    .battle_mut_for_test()
                    .actor_mut_for_test(10)
                    .unwrap();
                target.vitals.enabled = true;
                target.vitals.current.hp = hp;
                ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                context.context_mut().render();
                assert!(host.ui.selected_scene_actors(&host.commands)[5]);
                assert!(!host.ui.selected_scene_actors(&host.commands)[10]);
                assert!(host.ui.take_pending().is_none());
            }
            context.context_mut().io_mut().add_mouse_pos_event(mouse);
            for (index, down) in [false, true, true, false].into_iter().enumerate() {
                context.context_mut().io_mut().add_mouse_button_event(
                    if fatal_at.is_some_and(|(_, canceled)| canceled) {
                        imgui::MouseButton::Right
                    } else {
                        imgui::MouseButton::Left
                    },
                    down,
                );
                ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                context.context_mut().render();
                if fatal_at.is_some_and(|(at, _)| at == index) {
                    let rng = *host.commands.battle().rng();
                    let mp = host
                        .commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .current
                        .mp;
                    host.commands
                        .battle_mut_for_test()
                        .mutate_hp_for_test(source, -10000);
                    host.receive_damage(source).unwrap();
                    assert_eq!(
                        host.ui.selected_scene_labels(&host.commands),
                        [false; ACTOR_SLOTS]
                    );
                    let updates = if index == 2 { 2 } else { 1 };
                    for update in 0..updates {
                        assert!(host.advance(0.).unwrap().ui_command.is_none());
                        ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                        context.context_mut().render();
                        assert_eq!(
                            host.ui.selected_source(),
                            (update + 1 < updates).then_some(source),
                            "fatal source{source} at{index}, update{update}"
                        );
                        assert_eq!(
                            host.commands.battle().timeline().paused(),
                            update + 1 < updates,
                        );
                        assert!(
                            !host
                                .commands
                                .battle()
                                .timeline()
                                .meter(source)
                                .unwrap()
                                .held()
                        );
                        assert!(host.queued[source].is_none());
                        assert!(host.melees[source].is_none());
                    }
                    assert!(host.advance(0.).unwrap().ui_command.is_none());
                    assert_eq!(host.ui.selected_source(), other_ready.then_some(other));
                    assert_eq!(*host.commands.battle().rng(), rng);
                    assert_eq!(
                        host.commands
                            .battle()
                            .actor(source)
                            .unwrap()
                            .vitals
                            .current
                            .mp,
                        mp
                    );
                    assert!(host.blocked().is_none());
                    host.arena.scene.unload();
                    continue 'variants;
                }
                if index < 2 {
                    let slot = if invulnerable { 5 } else { 10 };
                    assert_eq!(
                        host.ui.selected_scene_actors(&host.commands),
                        std::array::from_fn(|index| index == slot)
                    );
                    let role = host.commands.battle().actor(slot).unwrap().role_id;
                    if slot == 10 {
                        assert!(host.arena.label_anchor(slot, role).is_none());
                    }
                    let entity = host.arena.actor(slot).unwrap();
                    let position = entity.transform().borrow().position();
                    if slot == 10 {
                        entity.transform().borrow_mut().set_position(&enemy_rest);
                    }
                    let anchor = host.arena.label_anchor(slot, role).unwrap();
                    let label = host
                        .ui
                        .scene_label(
                            &host.commands,
                            &host.arena.scene.camera(),
                            size,
                            slot,
                            anchor,
                        )
                        .unwrap();
                    assert_eq!(label.0, skin.role_name(role.unwrap()).unwrap());
                    assert_ne!(label.0, models[slot]);
                    host.ui.advance_party(&host.commands, 0., 0.).unwrap();
                    assert_eq!(
                        host.ui
                            .scene_label(
                                &host.commands,
                                &host.arena.scene.camera(),
                                size,
                                slot,
                                anchor,
                            )
                            .unwrap(),
                        label,
                        "zero effective delta must preserve the label",
                    );
                    entity.transform().borrow_mut().set_position(&position);
                } else {
                    assert_eq!(
                        host.ui.selected_scene_actors(&host.commands),
                        [false; ACTOR_SLOTS]
                    );
                }
                assert!(
                    host.commands.ready_actors().any(|slot| slot == source),
                    "drawing must not spend the turn"
                );
                if index == 2 {
                    assert!(host.advance(0.).unwrap().ui_command.is_none());
                }
            }
            let step = host.advance(0.).unwrap();
            let id = step.ui_command.unwrap().unwrap();
            if manager_slot == 1 {
                assert_eq!(
                    host.commands.melee_presentation_slots(id),
                    Err(CommandError::NotStarted)
                );
                let meter = host.commands.battle().timeline().meter(source).unwrap();
                assert_eq!(
                    (meter.ready, meter.action, meter.preparing, meter.held()),
                    (11500, 0, false, true)
                );
                assert!(host.melees[source].is_none());
                ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                context.context_mut().render();
                assert_eq!(host.ui.selected_source(), None);
                assert!(host.advance(0.).unwrap().ui_command.is_none());
            }
            assert_eq!(
                host.commands.melee_presentation_slots(id).unwrap(),
                (source, if invulnerable { 5 } else { 10 })
            );
            let meter = host.commands.battle().timeline().meter(source).unwrap();
            assert_eq!(
                (meter.ready, meter.action, meter.preparing, meter.held()),
                (0, 0, false, true)
            );
            assert!(host.melees[source].is_some());
            for _ in 0..2 {
                ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
                context.context_mut().render();
                assert_eq!(
                    host.ui.selected_source(),
                    (manager_slot == 1 && other_ready).then_some(other)
                );
                assert!(host.ui.take_pending().is_none());
            }
            host.advance(0.016).unwrap();
            assert_eq!(host.ui.selected_source(), other_ready.then_some(other));
            assert_eq!(host.commands.battle().timeline().paused(), other_ready);
            ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
            context.context_mut().render();
            assert!(host.ui.take_pending().is_none());
            let meter = host.commands.battle().timeline().meter(source).unwrap();
            assert_eq!(
                (meter.ready, meter.action, meter.preparing, meter.held()),
                (0, 0, false, true)
            );
            assert_eq!(
                host.commands.battle().actor(5).unwrap().vitals.current.hp,
                10000
            );
            assert_eq!(
                host.commands.battle().actor(10).unwrap().vitals.current.hp,
                10000
            );
            host.arena.scene.unload();
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_STATUS_ALPHA_ORACLE; controlled alpha backend"]
fn shipped_defeat_opacity_matches_native_prefix_and_both_ending_admission_paths() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_STATUS_ALPHA_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        crate::openpal3::scene::alpha_test_factory(),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let mut checked = 0;
    for case in native["terminal_prefixes"].as_array().unwrap() {
        let actors = case["actors"].as_array().unwrap();
        if case["phase"] != 2
            || case["blocking"] != false
            || (0..ACTOR_SLOTS).any(|slot| {
                actors[slot]["present"].as_bool().unwrap() != [0, 4, 5, 10].contains(&slot)
            })
        {
            continue;
        }
        let defeat = case["phase_after"] == 7;
        for manual in [false, true] {
            if manual && !defeat {
                continue;
            }
            let mut host = Box::new(live_admission_host(assets.clone(), 0, 0));
            host.set_turns_allowed(false);
            let state = std::array::from_fn(|slot| {
                host.commands
                    .battle()
                    .actor(slot)
                    .cloned()
                    .map(|mut actor| {
                        actor.vitals.enabled = actors[slot]["enabled"].as_bool().unwrap();
                        actor.vitals.removed = actors[slot]["removed"].as_bool().unwrap();
                        actor.vitals.invulnerable = actors[slot]["invulnerable"].as_bool().unwrap();
                        actor.vitals.current.hp = if actor.vitals.enabled { 100 } else { 0 };
                        actor
                    })
            });
            host.commands =
                BattleCommands::new(BattleState::new(state, Opening::EnemiesReady, 1, 0));
            for (slot, item) in [(0, 6603), (4, 82001)] {
                super::super::weapons::attach(
                    &assets,
                    &host.arena.scene,
                    slot,
                    host.arena.actor(slot).unwrap(),
                    assets.stats_data().item(item).unwrap(),
                )
                .unwrap();
            }
            let playbacks = std::array::from_fn::<_, ACTOR_SLOTS, _>(|slot| {
                host.arena.actor(slot).map(|entity| {
                    let controller = RoleController::get_role_controller(entity).unwrap();
                    let role = controller.inner::<RoleController>();
                    assert!(role.set_model_alpha(Some(0.2)));
                    role.playback_id()
                })
            });
            let mut terminal = BattleTerminal::new(Default::default());
            if manual {
                assert_eq!(
                    terminal.select(
                        host.commands.battle(),
                        TerminalSignals {
                            rounds: 0,
                            blocking_hit_group: false,
                            victory_group_active: false,
                            active_presentations: 0,
                        },
                    ),
                    Some(TerminalPhase::Defeat)
                );
                host.begin_ending(&assets, &terminal, None, EndingMusicState::default())
                    .unwrap();
            } else {
                let step = host.advance_trial(0., &mut terminal).unwrap();
                assert!(step.cleanup_audio.is_empty());
            }
            assert_eq!(
                terminal.phase(),
                if defeat {
                    TerminalPhase::Defeat
                } else {
                    TerminalPhase::Fighting
                }
            );
            for slot in [0, 4, 5, 10] {
                let controller =
                    RoleController::get_role_controller(host.arena.actor(slot).unwrap()).unwrap();
                let role = controller.inner::<RoleController>();
                let request = case["requests"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|request| request["slot"] == slot);
                let expected = request.map_or(Some(0.2), |request| {
                    request["enabled"]
                        .as_bool()
                        .unwrap()
                        .then(|| request["alpha"].as_f64().unwrap() as f32)
                });
                assert_eq!(role.model_alpha(), expected, "{slot}/{case}");
                assert_eq!(Some(role.playback_id()), playbacks[slot]);
            }
            if defeat && !manual {
                let controller =
                    RoleController::get_role_controller(host.arena.actor(0).unwrap()).unwrap();
                let role = controller.inner::<RoleController>();
                assert!(role.set_model_alpha(Some(0.12)));
                host.begin_ending(&assets, &terminal, None, EndingMusicState::default())
                    .unwrap();
                assert_eq!(role.model_alpha(), Some(0.12), "Cleanup must run only once");
            }
            host.arena.scene.unload();
            checked += 1;
        }
    }
    assert_eq!(checked, 12);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_GUARD_ENDING_ORACLE; controlled terminal inputs"]
fn shipped_held_guard_handoffs_match_native_without_admitting_inflight_or_stale_owners() {
    use crate::openpal3::{
        combat::{
            lifecycle::{BattleOutcome, BattleSettings},
            settlement::BattleSettlement,
        },
        states::persistent_state::PersistentState,
    };
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_GUARD_ENDING_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let data = assets.stats_data();
    let mut saved = PersistentState::new("OpenPAL3".into());
    for slot in [0, 4] {
        saved.party_mut().set_in_team(slot as i32, true);
        saved
            .stats_mut()
            .apply_battle_progress(slot, data.experience_threshold(20), 20)
            .unwrap();
    }
    for case in native["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|case| case["age"] == 12)
    {
        let source = case["source"].as_u64().unwrap() as usize;
        let victory = case["victory"].as_bool().unwrap();
        for stage in [
            "held",
            "unstarted",
            "pose",
            "stale_role",
            "stale_mesh",
            "stale_after_admission",
        ] {
            let mut host = Box::new(live_admission_host(assets.clone(), source, 0));
            let entity = host.arena.actor(source).unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            let id = host.queue_defend_command(source).unwrap();
            if stage != "unstarted" {
                host.advance(0.).unwrap();
                assert_eq!(role.active_animation_name(), "z14");
                if stage != "pose" {
                    entity.update(10.);
                    entity.update(0.);
                    assert!(host.advance(0.).unwrap().guards[0].1.activated);
                    assert!(host.advance(0.).unwrap().guards[0].1.finished);
                    assert_eq!(role.active_animation_name(), "z141");
                    assert_eq!(case["before"]["defending"], true);
                    assert!(!case["before"]["protected"].as_bool().unwrap());
                }
            }
            // Match the oracle's synthetic terminal HP/enabled inputs,
            // preserving the existing command and its released guard idle.
            let actors = std::array::from_fn(|slot| {
                host.commands
                    .battle()
                    .actor(slot)
                    .cloned()
                    .map(|mut actor| {
                        if (slot < 5) != victory {
                            actor.vitals.enabled = false;
                            actor.vitals.current.hp = 0;
                        }
                        actor
                    })
            });
            *host.commands.battle_mut_for_test() =
                BattleState::new(actors, Opening::EnemiesReady, 1, 0);
            let mut terminal = BattleTerminal::new(BattleSettings::default());
            terminal
                .select(
                    host.commands.battle(),
                    TerminalSignals {
                        rounds: 0,
                        blocking_hit_group: false,
                        victory_group_active: false,
                        active_presentations: 0,
                    },
                )
                .unwrap();
            let settlement = BattleSettlement::prepare(
                host.commands.battle(),
                &saved,
                &data,
                if victory {
                    BattleOutcome::Victory
                } else {
                    BattleOutcome::Defeat
                },
                true,
            )
            .unwrap();
            if stage == "stale_role" {
                role.replay_anim();
            } else if stage == "stale_mesh" {
                role.active_animation().play(true);
            }
            let playback = role.playback_id();
            let admitted = host.begin_ending(
                &assets,
                &terminal,
                victory.then_some(settlement.report()),
                EndingMusicState::default(),
            );
            if matches!(stage, "unstarted" | "stale_role" | "stale_mesh")
                || (stage == "pose" && !victory)
            {
                assert!(admitted.is_err(), "{source}/{victory}/{stage}");
                assert!(host.ending.is_none());
                assert_eq!(role.playback_id(), playback);
                host.arena.scene.unload();
                continue;
            }
            admitted.unwrap();
            assert_eq!(role.playback_id(), playback);
            if stage == "pose" {
                let step = host.advance(0.).unwrap();
                assert!(
                    step.guards
                        .iter()
                        .any(|(slot, g)| *slot == source && g.finished && g.cancelled)
                );
                assert!(host.guards[source].is_none());
                assert!(
                    !host
                        .commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .defending
                );
                assert_eq!(role.active_animation_name(), "z20");
                host.arena.scene.unload();
                continue;
            }
            if stage == "stale_after_admission" {
                role.active_animation().play(true);
                assert!(host.advance(0.).is_err());
                assert_eq!(role.playback_id(), playback);
                assert_eq!(role.active_animation_name(), "z141");
                assert!(host.blocked().is_some());
                host.arena.scene.unload();
                continue;
            }
            host.advance(0.).unwrap();
            assert_eq!(
                host.commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .defending,
                case["frames"][0]["commands"]["defending"]
                    .as_bool()
                    .unwrap(),
            );
            assert!(
                host.commands.cancel(id).is_err(),
                "expired command must be gone"
            );
            let native_clips: Vec<_> = case["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|event| {
                    event[0].as_i64().unwrap() >= case["age"].as_i64().unwrap() + 2
                        && event[1] == "select"
                })
                .map(|event| event[2].as_str().unwrap())
                .collect();
            assert_eq!(role.active_animation_name(), native_clips[0]);
            assert_eq!(
                role.playback_id(),
                playback + 1,
                "no intermediate idle clip"
            );
            if victory {
                entity.update(10.);
                entity.update(0.);
                for _ in 0..3 {
                    host.advance(0.).unwrap();
                }
                assert_eq!(role.active_animation_name(), *native_clips.last().unwrap());
            }
            assert!(host.blocked().is_none());
            host.arena.scene.unload();
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; original actors and CPU host, not native GPU"]
fn shipped_fatal_guard_releases_owner_without_rearming_or_losing_reaction_events() {
    let assets = Rc::new(AssetManager::new(
        crate::openpal3::scene::alpha_test_factory(),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let oracle: Option<serde_json::Value> = std::env::var("PAL3_GUARD_RESIDENT_FATAL_ORACLE")
        .ok()
        .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap());
    for source in [0, 4] {
        for state in [
            "pose",
            "reaction",
            "retained",
            "overflow",
            "stale_role",
            "stale_mesh",
            "unload",
        ] {
            let mut host = Box::new(live_admission_host_with_hp(assets.clone(), source, 0, 1));
            host.queue_defend_command(source).unwrap();
            host.advance(0.).unwrap();
            let entity = host.arena.actor(source).unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            if state != "pose" {
                host.receive_damage(source).unwrap();
                host.advance(0.).unwrap();
                assert_eq!(role.active_animation_name(), "z05");
            }
            let mesh = role.active_animation();
            let component = mesh.inner::<AnimatedMeshComponent>();
            if matches!(state, "retained" | "overflow") {
                component.set_animation_events(
                    (0..if state == "overflow" { 8 } else { 2 })
                        .map(|_| {
                            radiance::components::mesh::event::AnimationEvent::new(
                                "over".into(),
                                0.01,
                            )
                        })
                        .collect(),
                );
                entity.update(10.);
                entity.update(0.);
            }
            while host
                .commands
                .battle()
                .actor(source)
                .unwrap()
                .vitals
                .current
                .hp
                > 0
            {
                host.commands
                    .battle_mut_for_test()
                    .resolve_physical(5, source)
                    .unwrap();
            }
            if matches!(state, "stale_role" | "stale_mesh" | "unload") {
                match state {
                    "stale_role" => role.replay_anim(),
                    "stale_mesh" => role.active_animation().play(true),
                    "unload" => entity.unload(),
                    _ => unreachable!(),
                }
                assert!(host.advance(0.).is_err());
                assert!(host.blocked().is_some());
                assert!(host.guards[source].is_some());
                host.arena.scene.unload();
                continue;
            }
            let playback = host.actor_playback(source).unwrap();
            host.receive_damage(source).unwrap();
            assert!(host.guards[source].is_none(), "{source}/{state}");
            assert!(host.actor_tasks[source].owner().is_none());
            assert_eq!(host.actor_playback(source).unwrap(), playback);
            assert!(host.commands.battle().actor(source).unwrap().vitals.enabled);
            host.advance(0.).unwrap();
            assert_eq!(role.active_animation_name(), "z05");
            if state == "overflow" {
                assert!(component.animation_events_overflowed());
                assert!(
                    host.advance(0.)
                        .err()
                        .unwrap()
                        .to_string()
                        .contains("EventQueueOverflow")
                );
                assert!(host.blocked().is_some());
            } else {
                if state == "retained" {
                    assert!(
                        host.advance(0.)
                            .unwrap()
                            .reactions
                            .iter()
                            .any(|(slot, reaction)| *slot == source && reaction.over)
                    );
                }
                for _ in 0..600 {
                    host.advance(1. / 60.).unwrap();
                    entity.update(1. / 60.);
                    assert_ne!(role.active_animation_name(), "z14");
                    if host.actor_tasks[source].is_idle() && host.idle_reactions[source].is_none() {
                        break;
                    }
                }
                assert!(host.actor_tasks[source].is_idle());
                assert!(host.idle_reactions[source].is_none());
                assert_eq!(role.active_animation_name(), "z18");
                assert!(host.blocked().is_none());
                if let Some(oracle) = &oracle {
                    let native = oracle["cases"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|case| {
                            case["source"] == source
                                && case["delta"] == -200
                                && case["reacting"] == (state != "pose")
                                && case["prefill"] == false
                                && case["paused"] == false
                        })
                        .unwrap();
                    assert_eq!(native["plays"].as_array().unwrap().len(), 2);
                    assert_eq!(
                        native["frames"].as_array().unwrap().last().unwrap()["state"]["tasks"],
                        0
                    );
                }
            }
            assert!(
                !host
                    .commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .defending
            );
            host.arena.scene.unload();
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; original actors with controlled alpha backend, not native GPU"]
fn shipped_fatal_damage_restores_opacity_before_normalization_and_reaction() {
    let assets = Rc::new(AssetManager::new(
        crate::openpal3::scene::alpha_test_factory(),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for victim in [0, 4, 5, 10] {
        let mut host = Box::new(live_admission_host(assets.clone(), victim, 0));
        let killer = if victim < 5 { 5 } else { 0 };
        let entity = host.arena.actor(victim).unwrap();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let role = controller.inner::<RoleController>();
        assert!(role.set_model_alpha(Some(0.5)));
        host.commands
            .battle_mut_for_test()
            .resolve_physical(killer, victim)
            .unwrap();
        assert!(
            host.commands
                .battle()
                .actor(victim)
                .unwrap()
                .vitals
                .current
                .hp
                > 0
        );
        host.receive_damage(victim).unwrap();
        host.advance(0.).unwrap();
        assert_eq!(role.model_alpha(), Some(0.5));
        while host
            .commands
            .battle()
            .actor(victim)
            .unwrap()
            .vitals
            .current
            .hp
            > 0
        {
            host.commands
                .battle_mut_for_test()
                .resolve_physical(killer, victim)
                .unwrap();
        }

        assert!(host.commands.battle().actor(victim).unwrap().vitals.enabled);
        assert_eq!(role.model_alpha(), Some(0.5));
        let playback = host.actor_playback(victim).unwrap();
        host.receive_damage(victim).unwrap();
        assert_eq!(role.model_alpha(), None);
        assert_eq!(host.actor_playback(victim).unwrap(), playback);
        assert!(host.commands.battle().actor(victim).unwrap().vitals.enabled);
        for _ in 0..600 {
            host.advance(1. / 60.).unwrap();
            host.arena.scene.update(1. / 60.);
            assert_eq!(role.model_alpha(), None);
            if host.actor_tasks[victim].is_idle() && host.idle_reactions[victim].is_none() {
                break;
            }
        }
        assert!(host.actor_tasks[victim].is_idle() && host.idle_reactions[victim].is_none());
        assert_eq!(
            role.active_animation_name(),
            if victim < 5 { "z18" } else { "z1" }
        );
        host.arena.scene.unload();
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_VICTORY_OPACITY_ORACLE; controlled renderer"]
fn shipped_victory_opacity_matches_native_and_is_not_restarted_by_ending_admission() {
    use crate::openpal3::{
        combat::{
            lifecycle::{BattleOutcome, BattleSettings},
            settlement::BattleSettlement,
        },
        states::persistent_state::PersistentState,
    };
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_VICTORY_OPACITY_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        crate::openpal3::scene::alpha_test_factory(),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let data = assets.stats_data();
    let mut saved = PersistentState::new("OpenPAL3".into());
    for slot in [0, 4] {
        saved.party_mut().set_in_team(slot as i32, true);
        saved
            .stats_mut()
            .apply_battle_progress(slot, data.experience_threshold(20), 20)
            .unwrap();
    }
    let mut checked = 0;
    for case in native["cases"].as_array().unwrap() {
        let initial = case["alpha"].as_f64().unwrap() as f32;
        if ![-0.25, 0.44, 1.].contains(&initial) || case["start"] != 0. || case["cancel"] != true {
            continue;
        }
        for manual in [false, true] {
            let ending_supported =
                !case["removed"].as_bool().unwrap() || !case["enabled"].as_bool().unwrap();
            if manual && !ending_supported {
                continue;
            }
            let mut host = Box::new(live_admission_host(assets.clone(), 0, 0));
            host.set_turns_allowed(false);
            host.time = 0.;
            let state = std::array::from_fn(|slot| {
                host.commands
                    .battle()
                    .actor(slot)
                    .cloned()
                    .map(|mut actor| {
                        actor.vitals.invulnerable =
                            slot != 0 || case["invulnerable"].as_bool().unwrap();
                        if slot == 0 {
                            actor.vitals.enabled = case["enabled"].as_bool().unwrap();
                            actor.vitals.current.hp = if actor.vitals.enabled { 10000 } else { 0 };
                            actor.vitals.removed = case["removed"].as_bool().unwrap();
                        }
                        actor
                    })
            });
            host.commands =
                BattleCommands::new(BattleState::new(state, Opening::EnemiesReady, 1, 0));
            for (slot, item) in [(0, 6603), (4, 82001)] {
                super::super::weapons::attach(
                    &assets,
                    &host.arena.scene,
                    slot,
                    host.arena.actor(slot).unwrap(),
                    data.item(item).unwrap(),
                )
                .unwrap();
            }
            for slot in [0, 4, 5, 10] {
                let controller =
                    RoleController::get_role_controller(host.arena.actor(slot).unwrap()).unwrap();
                assert!(
                    controller
                        .inner::<RoleController>()
                        .set_model_alpha((initial != 1.).then_some(initial))
                );
            }
            let mut terminal = BattleTerminal::new(BattleSettings {
                max_rounds: 0,
                ..Default::default()
            });
            if manual {
                terminal
                    .select(
                        host.commands.battle(),
                        TerminalSignals {
                            rounds: 0,
                            blocking_hit_group: false,
                            victory_group_active: false,
                            active_presentations: 0,
                        },
                    )
                    .unwrap();
            } else {
                let step = host.advance_trial(0., &mut terminal).unwrap();
                assert_eq!(
                    step.cleanup_audio,
                    vec![
                        AudioCue {
                            name: "wd020".into()
                        };
                        2
                    ]
                );
            }
            assert_eq!(terminal.phase(), TerminalPhase::Victory);
            let settlement = BattleSettlement::prepare(
                host.commands.battle(),
                &saved,
                &data,
                BattleOutcome::Victory,
                true,
            )
            .unwrap();
            let controller =
                RoleController::get_role_controller(host.arena.actor(0).unwrap()).unwrap();
            let role = controller.inner::<RoleController>();
            for (index, frame) in case["frames"].as_array().unwrap().iter().enumerate() {
                if ending_supported && ((manual && index == 0) || (!manual && index == 2)) {
                    host.begin_ending(
                        &assets,
                        &terminal,
                        Some(settlement.report()),
                        EndingMusicState::default(),
                    )
                    .unwrap();
                    assert!(host.advance(f64::NAN).is_err());
                }
                for slot in [0, 4, 5, 10] {
                    assert_eq!(
                        host.commands
                            .battle()
                            .actor(slot)
                            .unwrap()
                            .vitals
                            .invulnerable,
                        slot >= 5
                    );
                }
                let now = frame["now"].as_f64().unwrap() as f32;
                let step = host.advance(f64::from(now) - f64::from(host.time)).unwrap();
                assert_eq!(
                    step.cleanup_audio,
                    if manual && index == 0 {
                        vec![
                            AudioCue {
                                name: "wd020".into()
                            };
                            2
                        ]
                    } else {
                        Vec::new()
                    }
                );
                assert_eq!(
                    role.model_alpha(),
                    frame["alpha"].as_f64().map(|v| v as f32),
                    "{manual}/{case}"
                );
                assert_eq!(
                    host.victory_opacity.as_ref().unwrap()[0]
                        .as_ref()
                        .is_some_and(ActorOpacityRestore::active),
                    frame["active"].as_bool().unwrap()
                );
                for slot in [5, 10] {
                    let controller =
                        RoleController::get_role_controller(host.arena.actor(slot).unwrap())
                            .unwrap();
                    assert_eq!(
                        controller.inner::<RoleController>().model_alpha(),
                        (initial != 1.).then_some(initial)
                    );
                }
            }
            host.arena.scene.unload();
            checked += 1;
        }
    }
    assert_eq!(checked, 42);
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; original actors with controlled alpha backend, not native GPU"]
fn shipped_fatal_marker_resets_body_opacity_in_the_same_host_update() {
    let assets = Rc::new(AssetManager::new(
        crate::openpal3::scene::alpha_test_factory(),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for victim in [0, 4, 5, 10] {
        let mut host = Box::new(live_admission_host_with_hp(assets.clone(), victim, 0, 1));
        let killer = if victim < 5 { 5 } else { 0 };
        let entity = host.arena.actor(victim).unwrap();
        let controller = RoleController::get_role_controller(entity).unwrap();
        let role = controller.inner::<RoleController>();
        assert!(role.set_model_alpha(Some(0.5)));
        let id = host
            .commands
            .queue_attack_with_markers(killer, victim, AttackMarkers::NATIVE)
            .unwrap();
        host.queued[killer] = Some(id);
        let mut died = false;
        for _ in 0..600 {
            let report = host.advance(1. / 60.).unwrap();
            if host
                .commands
                .battle()
                .actor(victim)
                .unwrap()
                .vitals
                .current
                .hp
                == 0
            {
                assert!(report.melees.iter().any(|(_, step)| {
                    step.hits
                        .iter()
                        .any(|hit| hit.recipient == Some(victim) && hit.hp_change < 0)
                }));
                assert_eq!(role.model_alpha(), None);
                died = true;
                break;
            }
            assert_eq!(role.model_alpha(), Some(0.5));
            host.arena.scene.update(1. / 60.);
        }
        assert!(died, "No actual fatal animation marker for slot {victim}");
        host.arena.scene.unload();
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_ROUND_CAST_ORACLE; CPU terminal boundary only"]
fn shipped_casting_trial_terminal_matches_native_round_limit_boundary() {
    use crate::openpal3::combat::{lifecycle::BattleSettings, timeline::READY_THRESHOLD};
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_ROUND_CAST_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let data = assets.stats_data();
    for case in native["cases"].as_array().unwrap() {
        let source = case["source"].as_u64().unwrap() as usize;
        let spell = case["spell"].as_u64().unwrap() as u32;
        let stage = case["stage"].as_str().unwrap();
        let mut host = casting_host(assets.clone(), source);
        let profile = EnemyAiProfile::from_role(data.combat_role(706).unwrap());
        let id = host
            .commands
            .queue_enemy_spell(source, &profile, spell, SpellTargets::Single(0), &data)
            .unwrap();
        host.queued[source] = Some(id);
        if stage != "queued" {
            host.advance(0.).unwrap();
        }
        if matches!(stage, "casting" | "effect_due") {
            host.commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(source, 0, READY_THRESHOLD, true);
            for _ in 0..3 {
                host.advance(0.125).unwrap();
                host.arena.scene.update(0.125);
            }
            assert!(host.casts[source].is_some());
        }
        if case["blocking"].as_bool().unwrap() {
            host.commands
                .battle_mut_for_test()
                .timeline_mut()
                .set_progress(0, READY_THRESHOLD, 0, false);
            host.queue_attack(0, source).unwrap();
        }
        let mut terminal = BattleTerminal::new(BattleSettings {
            max_rounds: 1,
            must_fail: case["must_fail"].as_bool().unwrap(),
            ..Default::default()
        });
        let selected = terminal.select(
            host.commands.battle(),
            TerminalSignals {
                rounds: 1,
                blocking_hit_group: host.trial_terminal_blocked(),
                victory_group_active: false,
                active_presentations: 0,
            },
        );
        assert_eq!(selected.is_some(), case["mode"] == 5, "{case}");
        assert!(host.commands.spell_action(id).is_ok());
        assert!(host.has_pending_presentations());
        if selected.is_some() {
            assert_eq!(terminal.phase(), TerminalPhase::Victory);
            assert!(
                !case["cancelled"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v == true)
            );
        }
        if stage == "effect_due" {
            let before = host
                .commands
                .battle()
                .actor(source)
                .unwrap()
                .vitals
                .current
                .mp;
            let mut boundary = BattleTerminal::new(BattleSettings {
                max_rounds: 0,
                must_fail: case["must_fail"].as_bool().unwrap(),
                ..Default::default()
            });
            host.set_max_rounds(0);
            let step = host.advance_trial(2., &mut boundary).unwrap();
            if selected.is_some() {
                assert_eq!(boundary.phase(), TerminalPhase::Victory);
                assert!(step.casts.is_empty());
                assert_eq!(
                    host.commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .current
                        .mp,
                    before,
                );
                assert!(
                    !host
                        .commands
                        .battle()
                        .actor(0)
                        .unwrap()
                        .poison
                        .active
                        .iter()
                        .any(|&v| v)
                );
                assert_eq!(case["late_packets"], 1);
            } else {
                assert_eq!(boundary.phase(), TerminalPhase::Fighting);
                assert!(step.casts.iter().any(|(_, cast)| {
                    cast.callback
                        .as_ref()
                        .is_some_and(|step| step.effect.is_some())
                }));
                assert_eq!(
                    host.commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .current
                        .mp,
                    before - data.magic(spell).unwrap().mp_cost,
                );
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_CAST_GROUP_ORACLE; controlled model-over events"]
fn shipped_casting_group_matches_original_ownership_and_callback_clocks() {
    use crate::openpal3::combat::timeline::READY_THRESHOLD;
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_CAST_GROUP_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let data = assets.stats_data();
    let links = assets.combat_effect_links();
    for case in native["cases"].as_array().unwrap() {
        let source = case["source"].as_u64().unwrap() as usize;
        let spell = case["spell"].as_u64().unwrap() as u32;
        let variant = case["variant"].as_str().unwrap();
        let mut host = casting_host(assets.clone(), source);
        let profile = EnemyAiProfile::from_role(data.combat_role(706).unwrap());
        let id = host
            .commands
            .queue_enemy_spell(source, &profile, spell, SpellTargets::Single(0), &data)
            .unwrap();
        host.commands.advance_to(0.).unwrap();
        host.commands
            .battle_mut_for_test()
            .timeline_mut()
            .set_progress(source, 0, READY_THRESHOLD, true);
        host.commands.advance_to(0.).unwrap();
        let entity = host.arena.actor(source).unwrap();
        let mut cast = CastingPresentation::new(
            &mut host.commands,
            id,
            entity.clone(),
            ActorTaskQueue::default(),
            0.,
            &links,
            &data,
        )
        .unwrap();
        let mut effects = 0;
        for (frame, expected) in case["frames"].as_array().unwrap().iter().enumerate() {
            if frame == 4 && variant == "hit" {
                cast.receive_damage(&host.commands).unwrap();
            }
            if frame == 4 && variant == "death" {
                while host
                    .commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .current
                    .hp
                    > 0
                {
                    host.commands
                        .battle_mut_for_test()
                        .resolve_physical(0, source)
                        .unwrap();
                }
                host.commands.normalize_resources();
            }
            if matches!(frame, 6 | 8) {
                // This oracle supplies only over, not authored work messages.
                RoleController::get_role_controller(entity.clone())
                    .unwrap()
                    .inner::<RoleController>()
                    .active_animation()
                    .inner::<AnimatedMeshComponent>()
                    .set_animation_events(vec![
                        radiance::components::mesh::event::AnimationEvent::new("over".into(), 0.),
                    ]);
                entity.update(10.);
                entity.update(0.);
            }
            let step = cast
                .advance(
                    &mut host.commands,
                    expected["now"].as_f64().unwrap() as f32,
                    [true; ACTOR_SLOTS],
                    &data,
                    false,
                )
                .unwrap();
            // This older oracle polls 514ae0 after its group/actor scans,
            // rather than reproducing 513060's full root-first frame.
            host.commands
                .advance_to(expected["now"].as_f64().unwrap() as f32)
                .unwrap();
            effects += usize::from(
                step.callback
                    .as_ref()
                    .is_some_and(|step| step.effect.is_some()),
            );
            let label = format!("{source}/{spell}/{variant}/{frame}");
            assert_eq!(
                step.finished,
                !expected["command_active"].as_bool().unwrap(),
                "{label}"
            );
            assert_eq!(
                cast.actor_idle(),
                expected["tasks"].as_u64().unwrap() == 0,
                "{label}"
            );
            assert_eq!(
                effects as u64,
                expected["effects"].as_u64().unwrap(),
                "{label}"
            );
            assert_eq!(
                host.commands.spell_action(id).is_ok(),
                !step.finished,
                "{label}"
            );
        }
        host.arena.scene.unload();
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_CAMERA_SPELL_NAME_ORACLE"]
fn shipped_camera_records_control_owned_casting_banners_without_reopening_finished_names() {
    use common::store_ext::StoreExt2;
    use fileformats::pal3::camera::CameraCatalog;
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_CAMERA_SPELL_NAME_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let data = assets.stats_data();
    let catalog = CameraCatalog::read(
        &assets
            .vfs()
            .read_to_end("/basedata/basedata/cbdata/flexcam.dat")
            .unwrap(),
    )
    .unwrap();
    let ordinary = catalog.group(0).unwrap()[0];
    let suppressed = catalog.group(20).unwrap()[0];
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        match slot {
            0 => "101",
            4 => "102",
            _ => "B06",
        }
        .to_owned()
    });
    for source in [0, 4, 5, 10] {
        let mut final_rng = None;
        for case in native["cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|case| case["source"] == source)
        {
            for native_skin in [false, true] {
                let mut host = casting_host(assets.clone(), source);
                if source < 5 {
                    let actors =
                        std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
                    let mut magic = crate::openpal3::states::magic::MagicState::default();
                    assert!(magic.learn(source as i32, 301, &data));
                    host.commands = BattleCommands::new(
                        BattleState::new(actors, Opening::PartyReady, 1, 0).with_party_magic(magic),
                    );
                    host.commands.set_running(true);
                    for slot in 0..5 {
                        if slot != source {
                            host.commands
                                .battle_mut_for_test()
                                .timeline_mut()
                                .set_progress(slot, 0, 0, false);
                        }
                    }
                }
                if native_skin {
                    host.set_ui_skin(skin.clone(), &models).unwrap();
                }
                let variant = case["variant"].as_str().unwrap();
                host.entry = EntryCamera::new(if case["frames"][0]["suppressed"] == true {
                    suppressed
                } else {
                    ordinary
                })
                .unwrap();
                host.entry
                    .update_camera(&mut host.arena.scene.camera_mut(), host.time - 2.)
                    .unwrap();
                assert!(
                    host.entry
                        .update_camera(&mut host.arena.scene.camera_mut(), host.time)
                        .unwrap()
                );
                let spell = if source < 5 { 301 } else { 207 };
                let id = if source < 5 {
                    host.commands
                        .queue_player_spell(source, spell, SpellTargets::Single(5), &data)
                        .unwrap()
                } else {
                    let profile = EnemyAiProfile::from_role(data.combat_role(706).unwrap());
                    host.commands
                        .queue_enemy_spell(source, &profile, spell, SpellTargets::Single(0), &data)
                        .unwrap()
                };
                host.queued[source] = Some(id);
                let initial_mp = host
                    .commands
                    .battle()
                    .actor(source)
                    .unwrap()
                    .vitals
                    .current
                    .mp;
                let ui_manager = crate::test_imgui::ui_manager();
                let context = ui_manager.imgui_context();
                context.context_mut().set_ini_filename(None);
                context.context_mut().fonts().build_rgba32_texture();
                let mut admitted = None;
                let mut switched = false;
                let mut effects = 0;
                let mut shows = 0;
                let mut hides = 0;
                let mut checked = [false; 2];
                for _ in 0..1200 {
                    if admitted.is_some_and(|start| host.time - start >= 0.25) && !switched {
                        if matches!(variant, "hidden_late" | "restore_after_hidden") {
                            host.entry = EntryCamera::new(if variant == "hidden_late" {
                                suppressed
                            } else {
                                ordinary
                            })
                            .unwrap();
                            host.entry
                                .update_camera(&mut host.arena.scene.camera_mut(), host.time - 2.)
                                .unwrap();
                            assert!(
                                host.entry
                                    .update_camera(&mut host.arena.scene.camera_mut(), host.time)
                                    .unwrap()
                            );
                        }
                        switched = true;
                    }
                    let step = host.advance(1. / 60.).unwrap();
                    for (_, cast) in &step.casts {
                        if cast.name.show || cast.name.finished {
                            admitted.get_or_insert(host.time);
                        }
                        shows += usize::from(cast.name.show);
                        hides += usize::from(cast.name.hide);
                        effects +=
                            usize::from(cast.callback.as_ref().is_some_and(|c| c.effect.is_some()));
                    }
                    let sample = usize::from(switched);
                    if admitted.is_some() && !checked[sample] {
                        let expected = case["frames"][if switched { 2 } else { 0 }]["widgets"]
                            [usize::from(source >= 5)]["visible"]
                            .as_bool()
                            .unwrap();
                        let rng = *host.commands.battle().rng();
                        for size in [[800., 600.], [1200., 900.], [1200., 700.], [800., 900.]] {
                            context.context_mut().io_mut().display_size = size;
                            for _ in 0..2 {
                                ui_frame(&ui_manager, |manager| {
                                    host.ui.draw_spell_names(manager, Some(&data), None)
                                });
                                let painted = context.context_mut().render().total_vtx_count > 0;
                                assert_eq!(painted, expected, "{source}/{variant}/{native_skin}");
                            }
                        }
                        assert_eq!(*host.commands.battle().rng(), rng);
                        checked[sample] = true;
                    }
                    host.arena.scene.update(1. / 60.);
                    if !host.has_pending_presentations() && host.commands.spell_action(id).is_err()
                    {
                        break;
                    }
                }
                assert_eq!(checked, [true; 2]);
                assert_eq!(effects, 1);
                assert_eq!(shows, usize::from(case["frames"][0]["suppressed"] == false));
                assert_eq!(hides, shows);
                assert!(!host.has_pending_presentations());
                assert!(host.commands.spell_action(id).is_err());
                assert!(
                    !host
                        .commands
                        .battle()
                        .timeline()
                        .meter(source)
                        .unwrap()
                        .held()
                );
                assert_eq!(
                    host.commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .current
                        .mp,
                    initial_mp - data.magic(spell).unwrap().mp_cost,
                );
                let rng = *host.commands.battle().rng();
                assert_eq!(*final_rng.get_or_insert(rng), rng);
                ui_frame(&ui_manager, |manager| {
                    host.ui.draw_spell_names(manager, Some(&data), None)
                });
                assert_eq!(context.context_mut().render().total_vtx_count, 0);
                host.arena.scene.unload();
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_CAMERA_SPELL_NAME_ORACLE"]
fn shipped_ending_camera_preserves_the_previous_name_flag_until_after_the_group_scan() {
    use super::super::{ending_music::EndingMusicState, timeline::READY_THRESHOLD};
    use common::store_ext::StoreExt2;
    use fileformats::pal3::camera::CameraCatalog;

    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_CAMERA_SPELL_NAME_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let expected = &native["selection_before_first_name"];
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let data = assets.stats_data();
    let catalog = CameraCatalog::read(
        &assets
            .vfs()
            .read_to_end("/basedata/basedata/cbdata/flexcam.dat")
            .unwrap(),
    )
    .unwrap();
    let mut host = casting_host(assets.clone(), 5);
    host.entry = EntryCamera::new(catalog.group(20).unwrap()[0]).unwrap();
    host.entry
        .update_camera(&mut host.arena.scene.camera_mut(), 0.)
        .unwrap();
    let profile = EnemyAiProfile::from_role(data.combat_role(706).unwrap());
    let id = host
        .commands
        .queue_enemy_spell(5, &profile, 207, SpellTargets::Single(0), &data)
        .unwrap();
    host.commands.advance_to(0.).unwrap();
    host.commands
        .battle_mut_for_test()
        .timeline_mut()
        .set_progress(5, 0, READY_THRESHOLD, true);
    host.commands.advance_to(0.).unwrap();
    host.casts[5] = Some(
        CastingPresentation::new(
            &mut host.commands,
            id,
            host.arena.actor(5).unwrap(),
            ActorTaskQueue::default(),
            0.,
            &assets.combat_effect_links(),
            &data,
        )
        .unwrap(),
    );
    // Supply ending admission while an already-ready cast awaits its first group scan.
    host.ending = Some(
        BattleEndingHost::new_defeat(&assets, &host.arena, 0., EndingMusicState::default())
            .unwrap(),
    );
    assert!(
        host.ending
            .as_ref()
            .unwrap()
            .suppresses_spell_names()
            .is_none()
    );
    let first = host.advance(1. / 60.).unwrap();
    let cast = &first.casts[0].1;
    assert_eq!(cast.name.finished, expected["name_finished"] == true);
    assert!(!cast.name.show && !cast.name.hide);
    assert_eq!(
        host.ending.as_ref().unwrap().suppresses_spell_names(),
        expected["after"].as_u64().map(|value| value != 0),
    );
    let second = host.advance(1. / 60.).unwrap();
    assert!(
        second
            .casts
            .iter()
            .all(|(_, cast)| !cast.name.show && !cast.name.hide)
    );
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH, PAL3_CASTING_MP_BOUNDARY_ORACLE and PAL3_CASTING_ROOT_COMPLETION_ORACLE; real models and native/fallback UI"]
fn shipped_casting_host_draws_and_retires_native_spell_names() {
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_CASTING_MP_BOUNDARY_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let root_native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_CASTING_ROOT_COMPLETION_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let data = assets.stats_data();
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        match slot {
            0 => "101",
            4 => "102",
            _ => "B06",
        }
        .to_owned()
    });
    for source in [0, 4, 5, 10] {
        let root_case = root_native["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["source"] == source && case["command_slot"] == 2)
            .unwrap();
        for (trial, native_skin, mp_mode) in [
            (false, false, "normal"),
            (true, false, "normal"),
            (false, true, "normal"),
            (true, true, "normal"),
            (false, false, "recovered_before_start"),
            (false, true, "recovered_before_start"),
            (false, false, "recovered_after_rejection"),
            (false, true, "recovered_after_rejection"),
            (false, false, "lost_after_start"),
            (false, true, "lost_after_start"),
        ]
        .into_iter()
        .filter(|(_, _, mode)| source < 5 || *mode == "normal")
        {
            let mut host = casting_host(assets.clone(), source);
            if source < 5 {
                let actors =
                    std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
                let mut magic = crate::openpal3::states::magic::MagicState::default();
                assert!(magic.learn(source as i32, 301, &data));
                host.commands = BattleCommands::new(
                    BattleState::new(actors, Opening::PartyReady, 1, 0).with_party_magic(magic),
                );
                host.commands.set_running(true);
                for slot in 0..5 {
                    if slot != source {
                        host.commands
                            .battle_mut_for_test()
                            .timeline_mut()
                            .set_progress(slot, 0, 0, false);
                    }
                }
            }
            if native_skin {
                host.set_ui_skin(skin.clone(), &models).unwrap();
            }
            let id = if source < 5 {
                host.commands
                    .queue_player_spell(source, 301, SpellTargets::Single(5), &data)
                    .unwrap()
            } else {
                let profile = EnemyAiProfile::from_role(data.combat_role(706).unwrap());
                host.commands
                    .queue_enemy_spell(source, &profile, 207, SpellTargets::Single(0), &data)
                    .unwrap()
            };
            host.queued[source] = Some(id);
            if matches!(
                mp_mode,
                "recovered_before_start" | "recovered_after_rejection"
            ) {
                host.commands
                    .battle_mut_for_test()
                    .actor_mut_for_test(source)
                    .unwrap()
                    .vitals
                    .current
                    .mp = 0;
            }
            let before_hp = host.commands.battle().actor(5).unwrap().vitals.current.hp;
            let ui_manager = crate::test_imgui::ui_manager();
            let context = ui_manager.imgui_context();
            context.context_mut().set_ini_filename(None);
            context.context_mut().io_mut().display_size = [800., 600.];
            context.context_mut().fonts().build_rgba32_texture();
            let mut shown = None;
            let mut hidden = false;
            let mut finished = false;
            let mut changed_mp = false;
            let mut animations = 0;
            let mut effects = 0;
            let mut group_completed = false;
            for _ in 0..1200 {
                let step = host.advance(1. / 60.).unwrap();
                for (_, cast) in &step.casts {
                    if cast.finished {
                        assert!(!group_completed);
                        group_completed = true;
                        assert_eq!(
                            host.commands.spell_action(id).is_ok(),
                            root_case["frames"][1]["groups"]["command_active"]
                                .as_bool()
                                .unwrap(),
                        );
                        assert_eq!(
                            host.commands
                                .battle()
                                .timeline()
                                .meter(source)
                                .unwrap()
                                .held(),
                            root_case["frames"][1]["groups"]["held"].as_bool().unwrap(),
                        );
                        assert!(host.casts[source].is_none());
                        assert!(host.actor_tasks[source].owner().is_none());
                    }
                    if cast.name.show {
                        assert!(shown.replace(host.time).is_none());
                        if mp_mode == "recovered_before_start" {
                            assert!(cast.callback.is_none());
                            host.commands
                                .battle_mut_for_test()
                                .actor_mut_for_test(source)
                                .unwrap()
                                .vitals
                                .current
                                .mp = 10000;
                            changed_mp = true;
                        }
                    }
                    if cast.name.hide {
                        assert!(!hidden);
                        hidden = true;
                    }
                    animations += usize::from(cast.animation_started);
                    if let Some(callback) = &cast.callback {
                        effects += usize::from(callback.effect.is_some());
                        if mp_mode == "recovered_after_rejection" && callback.presentation.ended {
                            assert!(!changed_mp && !callback.presentation.start_animation);
                            host.commands
                                .battle_mut_for_test()
                                .actor_mut_for_test(source)
                                .unwrap()
                                .vitals
                                .current
                                .mp = 10000;
                            changed_mp = true;
                        }
                        if mp_mode == "lost_after_start" && callback.presentation.start_animation {
                            assert!(!changed_mp && callback.effect.is_none());
                            host.commands
                                .battle_mut_for_test()
                                .actor_mut_for_test(source)
                                .unwrap()
                                .vitals
                                .current
                                .mp = 0;
                            changed_mp = true;
                        }
                    }
                }
                let frame = ui_manager.update(1. / 60., |_| {
                    if trial {
                        host.draw_trial_ui(&ui_manager, &models);
                    } else {
                        host.draw_ui(&ui_manager, &models);
                    }
                });
                drop(frame);
                let mut raw_context = context.context_mut();
                let draw = raw_context.render();
                let visible = draw.total_vtx_count > 0
                    && draw.draw_lists().any(|list| {
                        if native_skin {
                            list.vtx_buffer().windows(4).any(|vertices| {
                                vertices[0].pos == [300., 30.]
                                    && vertices[2].pos == [461., 87.]
                                    && vertices[0].uv == [0., 1. - 56.5 / 64.]
                                    && vertices[2].uv == [160.5 / 256., 1.]
                            })
                        } else {
                            list.vtx_buffer().iter().any(|vertex| {
                                (308. ..480.).contains(&vertex.pos[0])
                                    && (38. ..58.).contains(&vertex.pos[1])
                            })
                        }
                    });
                assert_eq!(
                    visible,
                    shown.is_some_and(|start| f64::from(host.time) - f64::from(start) <= 1.),
                    "source{source}, trial{trial}, native{native_skin}, mp{mp_mode}, t{}",
                    host.time
                );
                host.arena.scene.update(1. / 60.);
                if !host.has_pending_presentations() && shown.is_some() {
                    if host.commands.spell_action(id).is_ok() {
                        assert!(group_completed);
                        continue;
                    }
                    assert_eq!(
                        host.commands
                            .battle()
                            .timeline()
                            .meter(source)
                            .unwrap()
                            .held(),
                        root_case["frames"][2]["root"]["held"].as_bool().unwrap(),
                    );
                    finished = true;
                    break;
                }
            }
            assert!(
                finished && hidden && shown.is_some() && group_completed,
                "source{source}, trial{trial}, shown{shown:?}, hidden{hidden}, finished{finished}, t{}",
                host.time
            );
            assert!(host.casts[source].is_none());
            assert!(host.commands.spell_action(id).is_err());
            if mp_mode != "normal" {
                assert!(changed_mp);
                let expected = native["cases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|case| case["source"] == source && case["variant"] == mp_mode)
                    .unwrap()["frames"]
                    .as_array()
                    .unwrap()
                    .last()
                    .unwrap();
                assert_eq!(
                    animations,
                    expected["animations"].as_u64().unwrap() as usize
                );
                assert_eq!(effects, expected["dispatches"].as_u64().unwrap() as usize);
                let rejected = mp_mode == "recovered_after_rejection";
                assert_eq!(
                    host.commands
                        .battle()
                        .party_magic()
                        .unwrap()
                        .progress(source as i32, 301)
                        .unwrap()
                        .uses,
                    u8::from(!rejected)
                );
                assert_eq!(
                    host.commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .current
                        .mp,
                    if rejected {
                        10000
                    } else if mp_mode == "lost_after_start" {
                        0
                    } else {
                        10000 - data.magic(301).unwrap().mp_cost
                    }
                );
                if rejected {
                    assert_eq!(
                        host.commands.battle().actor(5).unwrap().vitals.current.hp,
                        before_hp
                    );
                }
            }
            host.arena.scene.unload();
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; real actor playback and CPU scene, not GPU rendering"]
fn shipped_casting_host_preserves_poison_costs_interruptions_and_death() {
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let data = assets.stats_data();
    for source in [5, 10] {
        for spell in [207, 215] {
            for variant in [
                "normal",
                "before_pose",
                "after_pose",
                "double_hit",
                "death",
                "death_at_effect",
            ] {
                let mut host = casting_host(assets.clone(), source);
                let profile = EnemyAiProfile::from_role(data.combat_role(706).unwrap());
                let id = host
                    .commands
                    .queue_enemy_spell(source, &profile, spell, SpellTargets::Single(0), &data)
                    .unwrap();
                host.queued[source] = Some(id);
                let mut starts = 0;
                let mut effects = 0;
                let mut injected = false;
                let mut poisoned = false;
                let mut callback_start = None;
                for _ in 0..1200 {
                    if variant == "death_at_effect"
                        && !injected
                        && callback_start.is_some_and(|start| {
                            let next = (f64::from(host.time) + 1. / 60.) as f32;
                            next - start
                                >= assets.combat_effect_links().get(spell).unwrap().effect_time
                        })
                    {
                        while host
                            .commands
                            .battle()
                            .actor(source)
                            .unwrap()
                            .vitals
                            .current
                            .hp
                            > 0
                        {
                            host.commands
                                .battle_mut_for_test()
                                .resolve_physical(0, source)
                                .unwrap();
                        }
                        // Leave enabled stale, as a marker earlier in the host scan does.
                        host.receive_damage(source).unwrap();
                        injected = true;
                    }
                    let step = host
                        .advance(1. / 60.)
                        .unwrap_or_else(|error| panic!("{source}/{spell}/{variant}: {error:#}"));
                    for (_, cast) in &step.casts {
                        if cast.callback.is_some() {
                            callback_start.get_or_insert(host.time);
                        }
                        starts += usize::from(cast.animation_started);
                        if let Some(effect) =
                            cast.callback.as_ref().and_then(|step| step.effect.as_ref())
                        {
                            effects += 1;
                            assert_eq!(effect.mp_change, -data.magic(spell).unwrap().mp_cost);
                            assert!(effect.targets[0].poison_changed);
                            assert_eq!(effect.targets[0].hp_change, 0);
                            assert!(
                                host.commands.battle().actor(0).unwrap().poison.active
                                    [if spell == 207 { 0 } else { 3 }]
                            );
                            poisoned = true;
                            assert!(
                                host.has_pending_presentations(),
                                "packet is not group retirement"
                            );
                        }
                    }
                    let before_pose = host.casts[source].is_some() && starts == 0;
                    if !injected
                        && ((variant == "before_pose" && before_pose)
                            || (matches!(variant, "after_pose" | "double_hit" | "death")
                                && starts > 0))
                    {
                        for _ in 0..if variant == "double_hit" { 2 } else { 1 } {
                            host.commands
                                .battle_mut_for_test()
                                .resolve_physical(0, source)
                                .unwrap();
                            if variant == "death" {
                                while host
                                    .commands
                                    .battle()
                                    .actor(source)
                                    .unwrap()
                                    .vitals
                                    .current
                                    .hp
                                    > 0
                                {
                                    host.commands
                                        .battle_mut_for_test()
                                        .resolve_physical(0, source)
                                        .unwrap();
                                }
                            }
                            host.commands.normalize_resources();
                            host.receive_damage(source).unwrap();
                        }
                        injected = true;
                    }
                    host.arena.scene.update(1. / 60.);
                    if !host.has_pending_presentations() && host.commands.spell_action(id).is_err()
                    {
                        break;
                    }
                }
                assert!(
                    !host.has_pending_presentations(),
                    "{source}/{spell}/{variant}"
                );
                assert_eq!(
                    host.commands.spell_action(id),
                    Err(CommandError::UnknownAction)
                );
                assert_eq!(
                    effects,
                    usize::from(!variant.starts_with("death")),
                    "{source}/{spell}/{variant}"
                );
                assert_eq!(poisoned, !variant.starts_with("death"));
                assert!(starts > 0);
                assert_eq!(
                    host.commands
                        .battle()
                        .actor(source)
                        .unwrap()
                        .vitals
                        .current
                        .mp,
                    10000 - data.magic(spell).unwrap().mp_cost * effects as i32,
                );
                if variant == "normal" {
                    let before = host.commands.battle().actor(0).unwrap().vitals.current.hp;
                    let mut poison_damage = false;
                    let mut reaction = false;
                    for _ in 0..3600 {
                        if !host.has_pending_presentations()
                            && host.commands.ready_actors().any(|slot| slot == 0)
                        {
                            host.queue_attack(0, 5).unwrap();
                        }
                        let step = host.advance(1. / 60.).unwrap();
                        if let Some(turns) = &step.turns {
                            poison_damage |= turns.turns.iter().any(|turn| {
                                turn.source == 0
                                    && turn.poison.iter().any(|tick| tick.hp_change < 0)
                            });
                        }
                        reaction |=
                            poison_damage && step.reactions.iter().any(|(slot, _)| *slot == 0);
                        host.arena.scene.update(1. / 60.);
                        if reaction {
                            break;
                        }
                    }
                    assert!(
                        poison_damage && reaction,
                        "{source}/{spell}: poison turn/reaction missing"
                    );
                    assert!(host.commands.battle().actor(0).unwrap().vitals.current.hp < before);
                }
                host.arena.scene.unload();
            }
        }
    }

    let mut host = casting_host(assets, 5);
    let profile = EnemyAiProfile::from_role(data.combat_role(706).unwrap());
    let id = host
        .commands
        .queue_enemy_spell(5, &profile, 207, SpellTargets::Single(0), &data)
        .unwrap();
    host.queued[5] = Some(id);
    for _ in 0..1200 {
        let step = host.advance(1. / 60.).unwrap();
        if step.casts.iter().any(|(_, step)| step.animation_started) {
            let controller =
                RoleController::get_role_controller(host.arena.actor(5).unwrap()).unwrap();
            assert!(
                controller
                    .inner::<RoleController>()
                    .try_play_anim("z1", crate::openpal3::scene::RoleAnimationRepeatMode::Loop,)
            );
            assert!(host.advance(1. / 60.).is_err());
            assert!(host.blocked().is_some());
            assert_eq!(
                host.commands.battle().actor(5).unwrap().vitals.current.mp,
                10000
            );
            assert!(
                !host
                    .commands
                    .battle()
                    .actor(0)
                    .unwrap()
                    .poison
                    .active
                    .contains(&true)
            );
            break;
        }
        host.arena.scene.update(1. / 60.);
    }
    assert!(host.blocked().is_some(), "casting pose never started");
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires local PAL3 assets and PAL3_LIVE_GROUP_OWNER_ORACLE"]
fn live_group_scheduler_matches_native_order_ownership_retention_and_auto_release() {
    use super::super::group_scheduler::GroupState;

    let oracle: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_LIVE_GROUP_OWNER_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));

    for case in oracle["order_cases"].as_array().unwrap() {
        let retire_before_start = case["retire_before_start"].as_bool().unwrap();
        let expected_actor4_slot = case["actor4_group_slot"].as_u64().unwrap() as usize;
        let mut host = Box::new(live_admission_host(assets.clone(), 0, 0));
        while !host.advance(1. / 60.).unwrap().entry_finished {
            host.arena.scene.update(1. / 60.);
        }
        for _ in 0..600 {
            if [0, 4, 5]
                .into_iter()
                .all(|slot| host.commands.ready_actors().any(|ready| ready == slot))
            {
                break;
            }
            host.advance(1. / 60.).unwrap();
            host.arena.scene.update(1. / 60.);
        }
        assert!(
            [0, 4, 5]
                .into_iter()
                .all(|slot| host.commands.ready_actors().any(|ready| ready == slot))
        );

        // Arrange root-slot order to test both retire_before_start (actor5 in slot 0,
        // actor0 in slot 1, later actor4 in slot 2) and start_before_retire (free slot 0
        // precedes actor5 in slot 2 so later actor4 enters slot 0 before actor5 retires).
        // Start actor5 slightly ahead of actor0 so actor5 finishes while actor0 is still active.
        let (id5, id0) = if retire_before_start {
            let id5 = host.queue_attack(5, 0).unwrap();
            for _ in 0..45 {
                host.advance(1. / 60.).unwrap();
                host.arena.scene.update(1. / 60.);
            }
            let id0 = host.queue_attack(0, 5).unwrap();
            (id5, id0)
        } else {
            let p0 = host.commands.queue_attack(4, 5).unwrap();
            let p1 = host.commands.queue_attack(0, 5).unwrap();
            let id5 = host.queue_attack(5, 0).unwrap();
            host.commands.cancel(p0).unwrap();
            host.commands.cancel(p1).unwrap();
            for _ in 0..45 {
                host.advance(1. / 60.).unwrap();
                host.arena.scene.update(1. / 60.);
            }
            let hole = host.commands.queue_attack(4, 5).unwrap();
            let id0 = host.queue_attack(0, 5).unwrap();
            host.commands.cancel(hole).unwrap();
            (id5, id0)
        };

        let step = host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
        let g5 = *host.command_groups.get(&id5).unwrap();
        let g0 = *host.command_groups.get(&id0).unwrap();
        assert_eq!(g5.slot, 0, "actor5 should own group slot 0");
        assert_eq!(g0.slot, 1, "actor0 should own group slot 1");
        // Global group-slot scan order: slot 0 (actor 5) dispatches BEFORE slot 1 (actor 0).
        let dispatch_actors: Vec<usize> = step.melees.iter().map(|(slot, _)| *slot).collect();
        assert_eq!(dispatch_actors, vec![5, 0], "{case}");
        // Actor task owner is group.generation, NOT ActionId::task_owner().
        let m5 = host.melees[5].as_ref().unwrap();
        let m0 = host.melees[0].as_ref().unwrap();
        assert_eq!(
            m5.actor_tasks_owner(),
            Some((u64::from(g5.generation), true))
        );
        assert_eq!(
            m0.actor_tasks_owner(),
            Some((u64::from(g0.generation), true))
        );
        assert_ne!(m5.task_owner(), id5.task_owner());
        assert_ne!(m0.task_owner(), id0.task_owner());

        // Advance until actor 5's melee finishes its group while actor 0 is still running.
        let mut actor5_finished = false;
        for _ in 0..600 {
            let step = host.advance(1. / 60.).unwrap();
            host.arena.scene.update(1. / 60.);
            if step.melees.iter().any(|(slot, s)| *slot == 5 && s.finished) {
                actor5_finished = true;
                break;
            }
        }
        assert!(actor5_finished, "actor5 melee did not finish");
        // Non-auto-release retention: finished melee group stays allocated in slot 0 until root poll!
        assert!(
            host.groups.is_allocated(g5),
            "finished melee must remain allocated before root poll"
        );
        assert_eq!(host.groups.state(g5), Some(GroupState::Finished));
        assert!(
            host.melees[0].is_some(),
            "actor0 should still be running in slot 1"
        );

        // Queue actor 4 now; on the next root scan, retire_before_start determines whether
        // actor 4 reuses group slot 0 or takes group slot 2.
        let id4 = host.queue_attack(4, 5).unwrap();
        let step = host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
        let g4 = *host.command_groups.get(&id4).unwrap();
        assert_eq!(g4.slot, expected_actor4_slot, "{case}");
        assert!(
            !host.groups.is_allocated(g5),
            "root poll must retire finished actor5 group"
        );
        let expected_actors = if retire_before_start {
            vec![4, 0]
        } else {
            vec![0, 4]
        };
        let actual_actors: Vec<usize> = step.melees.iter().map(|(slot, _)| *slot).collect();
        assert_eq!(actual_actors, expected_actors, "{case}");
        let m4 = host.melees[4].as_ref().unwrap();
        assert_eq!(
            m4.actor_tasks_owner(),
            Some((u64::from(g4.generation), true))
        );
        assert_ne!(m4.task_owner(), id4.task_owner());
        host.arena.scene.unload();
    }

    for case in oracle["guard_cases"].as_array().unwrap() {
        let source = case["source"].as_u64().unwrap() as usize;
        let mut host = Box::new(live_admission_host(assets.clone(), source, 0));
        while !host.advance(1. / 60.).unwrap().entry_finished {
            host.arena.scene.update(1. / 60.);
        }
        for _ in 0..600 {
            if host.commands.ready_actors().any(|ready| ready == source) {
                break;
            }
            host.advance(1. / 60.).unwrap();
            host.arena.scene.update(1. / 60.);
        }
        let id = host.queue_defend_command(source).unwrap();
        host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
        let guard_group = *host.command_groups.get(&id).unwrap();
        assert_eq!(guard_group.slot, 0);
        let guard = host.guards[source].as_ref().unwrap();
        assert_eq!(
            guard.actor_tasks_owner(),
            Some((u64::from(guard_group.generation), true))
        );
        assert_ne!(u64::from(guard_group.generation), id.task_owner());

        let mut finished = false;
        for _ in 0..600 {
            let step = host.advance(1. / 60.).unwrap();
            host.arena.scene.update(1. / 60.);
            if step
                .guards
                .iter()
                .any(|(slot, s)| *slot == source && s.finished)
            {
                finished = true;
                break;
            }
        }
        assert!(finished, "guard did not finish for source {source}");
        // Guard group19 has auto_release=true: immediately retired on completion!
        assert!(!host.groups.is_allocated(guard_group));
        assert_eq!(host.groups.active_count(), 0);
        assert!(!host.command_groups.contains_key(&id));
        host.arena.scene.unload();
    }
}

#[test]
#[ignore = "requires shipped PAL3 assets in PAL3_ASSET_PATH"]
fn live_resource_feedback_binds_global_scan_shared_rng_stacking_and_ui_draw() {
    use super::super::group_scheduler::GroupState;

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let names: [String; ACTOR_SLOTS] = std::array::from_fn(|_| String::new());
    let mut host = Box::new(live_admission_host(assets.clone(), 0, 1));
    while !host.advance(1. / 60.).unwrap().entry_finished {
        host.arena.scene.update(1. / 60.);
    }
    for _ in 0..600 {
        if host.commands.ready_actors().any(|ready| ready == 0) {
            break;
        }
        host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
    }

    // Queue melee attack from actor 0 -> enemy 5 (occupies group slot 0).
    let attack_id = host.queue_attack(0, 5).unwrap();
    host.advance(1. / 60.).unwrap();
    host.arena.scene.update(1. / 60.);
    let melee_group = *host.command_groups.get(&attack_id).unwrap();
    assert_eq!(melee_group.slot, 0);

    // Advance until melee hit publishes HP feedback into later slot 1 and executes it in the same scan.
    let mut hit_step = None;
    let mut feedback_group = None;
    for _ in 0..600 {
        let rng_before = host.commands.rng_mut().draws();
        let step = host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
        if let Some((slot, _)) = host
            .feedbacks
            .iter()
            .enumerate()
            .find(|(_, fb)| fb.is_some())
        {
            assert!(
                slot > melee_group.slot,
                "expected later-slot feedback allocation after melee slot 0, got {slot}"
            );
            assert!(
                !host.feedback_draws.is_empty(),
                "same-scan later-slot feedback must draw on the hit scan"
            );
            assert!(
                host.commands.rng_mut().draws() > rng_before,
                "live feedback must consume shared BattleCommands/BattleState CombatRng"
            );
            assert!(
                host.feedback_offsets[5] > 0.0,
                "same-scan feedback must stack target actor feedback offset"
            );
            feedback_group = host.groups.running_at(slot).map(|(id, _)| id);
            hit_step = Some(step);
            break;
        }
    }
    assert!(
        hit_step.is_some(),
        "melee attack never published HP feedback"
    );
    let fb_id = feedback_group.expect("published feedback must be a running LiveGroup");
    assert!(host.feedback_draws[0].text.starts_with('-'));

    // Live ImGui draw_controls must render the floating feedback text onto the background draw list.
    let ui_manager = crate::test_imgui::ui_manager();
    let ctx = ui_manager.imgui_context();
    ctx.context_mut().set_ini_filename(None);
    ctx.context_mut().io_mut().display_size = [800.0, 600.0];
    ctx.context_mut().fonts().build_rgba32_texture();
    // Warm up ImGui's first-frame window layout before comparing vertex counts.
    {
        ui_frame(&ui_manager, |manager| {
            host.draw_controls(manager, &names, true)
        });
        let _ = ctx.context_mut().render();
    }
    ui_frame(&ui_manager, |manager| {
        host.draw_controls(manager, &names, true)
    });
    let draw_vertices_with_feedback: usize = ctx
        .context_mut()
        .render()
        .draw_lists()
        .map(|list| list.vtx_buffer().len())
        .sum();
    let saved_draws = std::mem::take(&mut host.feedback_draws);
    ui_frame(&ui_manager, |manager| {
        host.draw_controls(manager, &names, true)
    });
    let draw_vertices_without_feedback: usize = ctx
        .context_mut()
        .render()
        .draw_lists()
        .map(|list| list.vtx_buffer().len())
        .sum();
    host.feedback_draws = saved_draws;
    assert!(
        draw_vertices_with_feedback > draw_vertices_without_feedback,
        "floating feedback text must emit ImGui draw vertices ({draw_vertices_with_feedback} vs {draw_vertices_without_feedback})"
    );

    // Subsequent frame decays feedback_offsets via native 503cf0 rate (0.04 * dt).
    let offset_before_decay = host.feedback_offsets[5];
    host.advance(1. / 60.).unwrap();
    host.arena.scene.update(1. / 60.);
    assert!(
        host.feedback_offsets[5] < offset_before_decay,
        "feedback offset must decay each frame"
    );

    // Advance past native 2.0s HP damage duration so feedback finishes and auto-retires on the next scan.
    for _ in 0..180 {
        host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
        if !host.groups.is_allocated(fb_id) {
            break;
        }
    }
    assert!(
        !host.groups.is_allocated(fb_id),
        "finished feedback group must auto-retire on next scan"
    );
    assert_eq!(host.groups.state(fb_id), Some(GroupState::Finished));
    assert!(host.feedbacks[fb_id.slot].is_none());
    assert!(host.feedback_draws.is_empty());

    // Earlier-hole deferral check: occupy slot 0, put melee in slot 1, free slot 0, and verify
    // feedback published into slot 0 defers to the next scan.
    let mut hole_host = Box::new(live_admission_host(assets, 0, 1));
    while !hole_host.advance(1. / 60.).unwrap().entry_finished {
        hole_host.arena.scene.update(1. / 60.);
    }
    for _ in 0..600 {
        if hole_host.commands.ready_actors().any(|ready| ready == 0) {
            break;
        }
        hole_host.advance(1. / 60.).unwrap();
        hole_host.arena.scene.update(1. / 60.);
    }
    let dummy_slot0 = hole_host
        .groups
        .allocate(19, Some([0; 11]), false, &mut hole_host.commands)
        .unwrap();
    assert_eq!(dummy_slot0.slot, 0);
    let hole_attack = hole_host.queue_attack(0, 5).unwrap();
    hole_host.advance(1. / 60.).unwrap();
    hole_host.arena.scene.update(1. / 60.);
    let hole_melee_group = *hole_host.command_groups.get(&hole_attack).unwrap();
    assert_eq!(hole_melee_group.slot, 1);
    assert!(hole_host.groups.retire(dummy_slot0));

    let mut deferred_verified = false;
    for _ in 0..600 {
        hole_host.advance(1. / 60.).unwrap();
        hole_host.arena.scene.update(1. / 60.);
        if hole_host.feedbacks[0].is_some() {
            assert!(
                hole_host.feedback_draws.is_empty(),
                "feedback allocated into earlier hole slot 0 during slot 1 melee must defer to next scan"
            );
            hole_host.advance(1. / 60.).unwrap();
            hole_host.arena.scene.update(1. / 60.);
            assert!(
                !hole_host.feedback_draws.is_empty(),
                "deferred slot 0 feedback must execute on the next scan"
            );
            deferred_verified = true;
            break;
        }
    }
    assert!(
        deferred_verified,
        "earlier-hole feedback deferral did not trigger"
    );

    hole_host.arena.scene.unload();
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; original actors and CPU host, not native GPU"]
fn live_ending_ui_renders_victory_banner_exp_gains_rewards_and_defeat_fade() {
    use std::cell::RefCell;

    use radiance_scripting::services::{
        sprite::SpriteUploader, texture_cache::ImguiTextureCache, texture_resolver::TextureResolver,
    };

    use crate::openpal3::{
        combat::{
            camera::Ending,
            ending_gains::Gain,
            lifecycle::{BattleOutcome, BattleSettings},
            settlement::BattleSettlement,
            timeline::Opening,
        },
        states::persistent_state::PersistentState,
    };

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let data = assets.stats_data();
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());

    for victory in [true, false] {
        let mut host = live_admission_host(assets.clone(), 0, 0);
        host.set_ui_skin(skin.clone(), &models).unwrap();
        let actors = std::array::from_fn(|slot| {
            host.commands
                .battle()
                .actor(slot)
                .cloned()
                .map(|mut actor| {
                    if (slot < 5) != victory {
                        actor.vitals.enabled = false;
                        actor.vitals.current.hp = 0;
                    }
                    actor
                })
        });
        *host.commands.battle_mut_for_test() = BattleState::new(actors, Opening::PartyReady, 6, 0);
        let mut saved = PersistentState::new("PAL3".to_owned());
        for slot in 0..5 {
            let in_team = host.commands.battle().actor(slot).is_some();
            saved.party_mut().set_in_team(slot as i32, in_team);
            if in_team {
                saved
                    .stats_mut()
                    .apply_battle_progress(slot, data.experience_threshold(20), 20)
                    .unwrap();
            }
        }
        let mut terminal = BattleTerminal::new(BattleSettings::default());
        terminal
            .select(
                host.commands.battle(),
                TerminalSignals {
                    rounds: 1,
                    blocking_hit_group: false,
                    victory_group_active: false,
                    active_presentations: 0,
                },
            )
            .unwrap();
        let settlement = BattleSettlement::prepare(
            host.commands.battle(),
            &saved,
            &data,
            if victory {
                BattleOutcome::Victory
            } else {
                BattleOutcome::Defeat
            },
            true,
        )
        .unwrap();
        let mut report = settlement.report().clone();
        if victory {
            report.money_gained = 120;
            report.items.push((6101, 1));
            report.gains.push(Gain::Level { role: 0, level: 2 });
        }
        host.begin_ending(
            &assets,
            &terminal,
            victory.then_some(&report),
            EndingMusicState::default(),
        )
        .unwrap();
        assert!(host.ending_ui.is_some());

        let ui_manager = crate::test_imgui::ui_manager();
        let context = ui_manager.imgui_context();
        context.context_mut().set_ini_filename(None);
        context.context_mut().io_mut().display_size = [800.0, 600.0];
        context.context_mut().fonts().build_rgba32_texture();

        let mut saw_banner_draw = false;
        let mut saw_rewards_draw = false;
        let mut saw_gain_draw = false;
        let mut saw_reward_notice_draw = false;
        let mut saw_fade_draw = false;
        for frame in 0..160 {
            let press = frame > 5 && frame % 12 == 0;
            let step = host
                .advance_with_ending_input(
                    0.2,
                    EndingUiInput {
                        pressed: press,
                        ..Default::default()
                    },
                    false,
                )
                .unwrap();
            let now = host.time;
            if victory {
                let _ = host.advance_ending_rows_to(now).unwrap();
                host.advance_ending_gauges(0.2).unwrap();
            }
            ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
            let mut raw_context = context.context_mut();
            let draw = raw_context.render();

            if let Some(ending) = &step.ending {
                match &ending.group {
                    super::super::ending_presentation::EndingGroupStep::Victory(g) => {
                        for event in &g.events {
                            match event {
                                super::super::ending_group::VictoryEvent::Ui(ui_step) => {
                                    if ui_step.banner == Some((Ending::Victory, true)) {
                                        assert!(draw.total_vtx_count > 0);
                                        saw_banner_draw = true;
                                    }
                                    if ui_step.show_rewards {
                                        assert!(draw.total_vtx_count > 0);
                                        saw_rewards_draw = true;
                                    }
                                    if ui_step.fade.is_some_and(|rgba| rgba[3] > 0) {
                                        assert!(draw.total_vtx_count > 0);
                                        saw_fade_draw = true;
                                    }
                                }
                                super::super::ending_group::VictoryEvent::Gain { .. } => {
                                    assert!(draw.total_vtx_count > 0);
                                    saw_gain_draw = true;
                                }
                                super::super::ending_group::VictoryEvent::Reward { .. } => {
                                    assert!(draw.total_vtx_count > 0);
                                    saw_reward_notice_draw = true;
                                }
                                super::super::ending_group::VictoryEvent::Music(_) => {}
                            }
                        }
                        if !g.active {
                            break;
                        }
                    }
                    super::super::ending_presentation::EndingGroupStep::Defeat(g) => {
                        for event in &g.events {
                            if let super::super::ending_group::EndingEvent::Ui(ui_step) = event {
                                if ui_step.banner == Some((Ending::Defeat, true)) {
                                    assert!(draw.total_vtx_count > 0);
                                    saw_banner_draw = true;
                                }
                                if ui_step.fade.is_some_and(|rgba| rgba[3] > 0) {
                                    assert!(draw.total_vtx_count > 0);
                                    saw_fade_draw = true;
                                }
                            }
                        }
                        if !g.active {
                            break;
                        }
                    }
                }
            }
        }
        assert!(saw_banner_draw, "victory={victory} never rendered banner");
        assert!(saw_fade_draw, "victory={victory} never rendered fade");
        if victory {
            assert!(saw_rewards_draw, "victory never rendered EXP/rewards panel");
            assert!(saw_gain_draw, "victory never rendered gain notice");
            assert!(
                saw_reward_notice_draw,
                "victory never rendered reward notice"
            );
        }
        assert!(host.blocked().is_none());
        host.arena.scene.unload();
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; no GPU"]
fn shipped_live_casting_binds_effect_world_and_gates_unsupported_kinds() {
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let mut host = casting_host(assets.clone(), 5);
    assert!(host.effect_world().is_some());
    let anchors = host.arena.visual_anchors();
    assert!(anchors.party_lineup.iter().all(|v| v.is_finite()));
    assert!(anchors.enemy_reference.iter().all(|v| v.is_finite()));
    assert!(anchors.actor_rest[0].is_some());
    assert!(anchors.actor_rest[5].is_some());

    // Exercise EffectRuntime directly against real shipped catalog entries:
    // sentinel (-1), supported shipped effects (all 15 PAL3 CEffObj classes), and unknown ID.
    let catalog = assets.combat_effect_catalog();
    let data = assets.stats_data();
    let spell = data.magic(301).unwrap();
    let mut runtime = EffectRuntime::new(
        catalog.clone(),
        #[cfg(not(vita))]
        assets.vfs_rc(),
        assets.component_factory(),
        0.,
    )
    .unwrap();
    let mut supported_id = None;
    let mut unsupported_count = 0usize;
    for id in 0..1024 {
        match EffectPlan::prepare(&catalog, id) {
            Ok(_) if supported_id.is_none() => supported_id = Some(id),
            Err(EffectWorldError::Playback(PlaybackError::UnsupportedKind)) => {
                unsupported_count += 1;
            }
            _ => {}
        }
    }
    let supported_id = supported_id.expect("shipped catalog has supported effects");
    assert_eq!(
        unsupported_count, 0,
        "all 15 shipped PAL3 CEffObj classes must now be supported"
    );

    let make_stage = |effect_id| fileformats::pal3::effect_link::EffectStage {
        effect_id,
        start_time: 0.,
        position: [0.; 3],
        position_flags: [0, 0, 1, 0],
    };
    assert_eq!(
        runtime
            .spawn_stage(anchors, make_stage(-1), 5, Some(0), spell)
            .unwrap(),
        None
    );
    let group = runtime
        .spawn_stage(anchors, make_stage(supported_id), 5, Some(0), spell)
        .unwrap()
        .expect("supported effect must spawn");
    assert!(runtime.world.group_active(group).unwrap());
    assert!(
        runtime
            .spawn_stage(anchors, make_stage(999_999), 5, Some(0), spell)
            .is_err(),
        "unknown effect IDs must fail closed"
    );
    for tick in 1..=600 {
        runtime.world.advance_to(tick as f32 / 60.).unwrap();
    }
    assert!(!runtime.world.group_active(group).unwrap());

    // Exercise live BattlePresentationHost casting through emitted visuals.
    let role_id = host.commands.battle().actor(5).unwrap().role_id.unwrap();
    let enemy_spell = EnemyAiProfile::from_role(data.combat_role(role_id).unwrap())
        .spells
        .into_iter()
        .find(|&id| id != 0)
        .expect("enemy role has an authored spell");
    let mut saw_visuals = false;
    let mut finished = false;
    host.queue_enemy_spell_for_test(5, enemy_spell, 0);
    for _ in 0..1200 {
        host.arena.scene.update(1. / 60.);
        let step = host.advance(1. / 60.).unwrap();
        for (slot, cast) in &step.casts {
            if *slot == 5 {
                if !cast.visuals.is_empty() {
                    saw_visuals = true;
                }
                if cast.finished {
                    finished = true;
                }
            }
        }
        if finished {
            break;
        }
    }
    assert!(saw_visuals, "live enemy cast must emit visual stages");
    assert!(finished, "live enemy cast must complete cleanly");
    assert!(host.blocked().is_none());
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; no GPU"]
fn shipped_victory_cancels_active_party_guard_into_victory_pose_while_defeat_stays_gated() {
    use super::super::{
        lifecycle::{BattleOutcome, BattleSettings, BattleTerminal, TerminalSignals},
        settlement::BattleSettlement,
    };
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let data = assets.stats_data();
    for (source, victory) in [(0, true), (4, true), (0, false)] {
        let mut host = live_admission_host(assets.clone(), source, 0);
        let actors = std::array::from_fn(|slot| host.commands.battle().actor(slot).cloned());
        host.commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
        host.commands.set_running(true);
        for slot in 0..ACTOR_SLOTS {
            if slot != source {
                host.commands
                    .battle_mut_for_test()
                    .timeline_mut()
                    .set_progress(slot, 0, 0, false);
            }
        }
        host.queue_defend_command(source).unwrap();
        // Advance until group19 starts z14 (in-flight guard pose).
        for _ in 0..60 {
            let step = host.advance(1. / 60.).unwrap();
            if step
                .guards
                .iter()
                .any(|(slot, g)| *slot == source && g.started)
            {
                break;
            }
        }
        assert!(host.guards[source].is_some());
        let entity = host.arena.actor(source).unwrap();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        let role = controller.inner::<RoleController>();
        assert_eq!(role.active_animation_name(), "z14");

        // Kill enemies (victory) or party (defeat) while group19 is active.
        for slot in 0..ACTOR_SLOTS {
            let kill = if victory { slot >= 5 } else { slot < 5 };
            if kill && host.commands.battle().actor(slot).is_some() {
                let hp = host
                    .commands
                    .battle()
                    .actor(slot)
                    .unwrap()
                    .vitals
                    .current
                    .hp;
                host.commands
                    .battle_mut_for_test()
                    .mutate_hp_for_test(slot, -hp);
            }
        }
        host.commands.normalize_resources();
        let mut terminal = BattleTerminal::new(BattleSettings::default());
        terminal
            .select(
                host.commands.battle(),
                TerminalSignals {
                    rounds: 0,
                    blocking_hit_group: false,
                    victory_group_active: false,
                    active_presentations: 0,
                },
            )
            .unwrap();
        let mut saved =
            crate::openpal3::states::persistent_state::PersistentState::new("PAL3".into());
        for slot in 0..5 {
            let in_team = host.commands.battle().actor(slot).is_some();
            saved.party_mut().set_in_team(slot as i32, in_team);
            if in_team {
                saved
                    .stats_mut()
                    .apply_battle_progress(slot, data.experience_threshold(20), 20)
                    .unwrap();
            }
        }
        let settlement = BattleSettlement::prepare(
            host.commands.battle(),
            &saved,
            &data,
            if victory {
                BattleOutcome::Victory
            } else {
                BattleOutcome::Defeat
            },
            true,
        )
        .unwrap();
        let admitted = host.begin_ending(
            &assets,
            &terminal,
            victory.then_some(settlement.report()),
            EndingMusicState::default(),
        );
        if !victory {
            assert!(admitted.is_err(), "defeat must keep in-flight guard gated");
            assert!(host.ending.is_none());
            host.arena.scene.unload();
            continue;
        }
        admitted.unwrap();
        let step = host.advance(0.).unwrap();
        assert!(
            step.guards
                .iter()
                .any(|(slot, g)| *slot == source && g.finished && g.cancelled)
        );
        assert!(host.guards[source].is_none());
        assert!(host.guard_idle_playback[source].is_none());
        assert!(
            !host
                .commands
                .battle()
                .actor(source)
                .unwrap()
                .vitals
                .defending
        );
        assert_eq!(role.active_animation_name(), "z20");
        assert!(host.blocked().is_none());
        host.arena.scene.unload();
    }
}

#[test]
#[ignore = "requires shipped PAL3 assets via PAL3_ASSET_PATH"]
fn shipped_trial_ui_enables_native_defend_and_hides_fallback_debug_window_with_skin() {
    use std::cell::RefCell;

    use radiance_scripting::services::{
        sprite::SpriteUploader, texture_cache::ImguiTextureCache, texture_resolver::TextureResolver,
    };

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());

    // 1) Without native skin, draw_trial_ui still draws the fallback window
    //    (always_auto_resize ImGui windows emit vertices on frame 2).
    let mut noskin = live_admission_host(assets.clone(), 0, 0);
    noskin.enable_trial_casting(&assets).unwrap();
    let ui_manager = crate::test_imgui::ui_manager();
    let ctx = ui_manager.imgui_context();
    ctx.context_mut().set_ini_filename(None);
    ctx.context_mut().fonts().build_rgba32_texture();
    ctx.context_mut().io_mut().display_size = [800., 600.];
    ctx.context_mut().io_mut().delta_time = 1. / 60.;
    ui_frame(&ui_manager, |manager| {
        noskin.draw_trial_ui(manager, &models)
    });
    let _ = ctx.context_mut().render();
    ui_frame(&ui_manager, |manager| {
        noskin.draw_trial_ui(manager, &models)
    });
    let mut raw_context = ctx.context_mut();
    let noskin_draw = raw_context.render();
    assert!(
        noskin_draw.total_vtx_count > 0,
        "no-skin trial host must still draw fallback window"
    );
    noskin.arena.scene.unload();

    // 2) With native skin, draw_trial_ui omits the fallback debug window
    //    and enables the native Defend command-wheel button (button[8]).
    let mut host = live_admission_host(assets.clone(), 0, 0);
    host.enable_trial_casting(&assets).unwrap();
    host.set_ui_skin(skin.clone(), &models).unwrap();
    assert!(host.guard_supported(0));
    assert!(host.select_source(0));

    // Frame 0 hovers Defend with draw_ui as baseline; frames 1..=2 hold the mouse
    // down and frames 3..=4 release it (SpellMouse lags physical input by 1 frame,
    // matching native 402a90). Every native-skin draw_trial_ui frame must match
    // draw_ui's draw-list count (no extra "PAL3 spell trial" debug window).
    let ui_manager = crate::test_imgui::ui_manager();
    let ctx = ui_manager.imgui_context();
    ctx.context_mut().set_ini_filename(None);
    ctx.context_mut().fonts().build_rgba32_texture();
    ctx.context_mut().io_mut().display_size = [800., 600.];
    ctx.context_mut().io_mut().delta_time = 1. / 60.;
    ctx.context_mut().io_mut().config_input_trickle_event_queue = false;
    ctx.context_mut().io_mut().mouse_pos = [144., 401.];
    ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
    let baseline_lists = ctx.context_mut().render().draw_lists_count();

    for frame in 1..=5 {
        ctx.context_mut().io_mut().mouse_pos = [144., 401.];
        ctx.context_mut().io_mut().mouse_down[0] = (1..=2).contains(&frame);
        ui_frame(&ui_manager, |manager| host.draw_trial_ui(manager, &models));
        let mut raw_context = ctx.context_mut();
        let draw = raw_context.render();
        if frame <= 3 {
            assert_eq!(
                draw.draw_lists_count(),
                baseline_lists,
                "native-skin draw_trial_ui must not emit an extra fallback ImGui debug window"
            );
        }
    }

    let step = host.advance(1. / 60.).unwrap();
    assert!(matches!(step.ui_command, Some(Ok(_))));
    let mut entered_guard = false;
    for _ in 0..120 {
        host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
        if host.guard_idle_playback[0].is_some()
            && host.commands.battle().actor(0).unwrap().vitals.defending
        {
            entered_guard = true;
            break;
        }
    }
    assert!(
        entered_guard,
        "clicking native Defend in draw_trial_ui must execute group19 into z141 guard"
    );
    assert!(host.blocked().is_none());
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires shipped PAL3 assets via PAL3_ASSET_PATH"]
fn shipped_trial_native_wheel_flee_prepares_rolls_and_displays_banner() {
    use std::cell::RefCell;

    use radiance_scripting::services::{
        sprite::SpriteUploader, texture_cache::ImguiTextureCache, texture_resolver::TextureResolver,
    };

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
    let mut host = live_admission_host(assets.clone(), 0, 0);
    host.commands
        .battle_mut_for_test()
        .actor_mut_for_test(0)
        .unwrap()
        .attributes
        .speed = 20;
    for slot in 1..ACTOR_SLOTS {
        host.commands
            .battle_mut_for_test()
            .timeline_mut()
            .set_progress(slot, 0, 0, false);
    }
    host.enable_trial_casting(&assets).unwrap();
    host.set_ui_skin(skin.clone(), &models).unwrap();
    host.set_no_flee(true);
    assert!(host.select_source(0));

    // Native wheel origin [10, 225] + Flee button[6] center [113, 215] = [123, 440].
    let ui_manager = crate::test_imgui::ui_manager();
    let ctx = ui_manager.imgui_context();
    ctx.context_mut().set_ini_filename(None);
    ctx.context_mut().fonts().build_rgba32_texture();
    ctx.context_mut().io_mut().display_size = [800., 600.];
    ctx.context_mut().io_mut().delta_time = 1. / 60.;
    ctx.context_mut().io_mut().config_input_trickle_event_queue = false;
    for frame in 0..=5 {
        ctx.context_mut().io_mut().mouse_pos = [123., 440.];
        ctx.context_mut().io_mut().mouse_down[0] = (1..=2).contains(&frame);
        ui_frame(&ui_manager, |manager| host.draw_trial_ui(manager, &models));
        ctx.context_mut().render();
    }
    let step = host.advance(1. / 60.).unwrap();
    assert!(matches!(step.ui_command, Some(Ok(_))));
    assert!(!step.escaped);

    let mut saw_fail_banner = false;
    for _ in 0..450 {
        let step = host.advance(1. / 60.).unwrap();
        assert!(!step.escaped);
        host.arena.scene.update(1. / 60.);
        if host
            .ui
            .visible_banner_captions()
            .iter()
            .any(|caption| {
                matches!(caption, Some(super::super::spell_name::BannerCaption::Text(text)) if *text == host.flee_labels.1)
            })
        {
            saw_fail_banner = true;
            break;
        }
    }
    assert!(
        saw_fail_banner,
        "failed native Flee must show lang.txt FleeFail banner on [CBUI+0x430]"
    );

    // Now allow flee with guaranteed positive chance and verify FleeSuccess + escaped.
    host.set_no_flee(false);
    {
        let hero = host
            .commands
            .battle_mut_for_test()
            .actor_mut_for_test(0)
            .unwrap();
        hero.level = 50;
        hero.attributes.luck = 50;
    }
    for slot in 1..ACTOR_SLOTS {
        host.commands
            .battle_mut_for_test()
            .timeline_mut()
            .set_progress(slot, 0, 0, false);
    }
    host.commands
        .battle_mut_for_test()
        .timeline_mut()
        .set_progress(0, super::super::timeline::READY_THRESHOLD, 0, false);
    assert!(host.select_source(0));
    for frame in 0..=5 {
        ctx.context_mut().io_mut().mouse_pos = [123., 440.];
        ctx.context_mut().io_mut().mouse_down[0] = (1..=2).contains(&frame);
        ui_frame(&ui_manager, |manager| host.draw_trial_ui(manager, &models));
        ctx.context_mut().render();
    }
    let step = host.advance(1. / 60.).unwrap();
    assert!(matches!(step.ui_command, Some(Ok(_))));

    let mut escaped = false;
    let mut saw_success_banner = false;
    for _ in 0..450 {
        let step = host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
        if step.escaped {
            escaped = true;
        }
        if host
            .ui
            .visible_banner_captions()
            .iter()
            .any(|caption| {
                matches!(caption, Some(super::super::spell_name::BannerCaption::Text(text)) if *text == host.flee_labels.0)
            })
        {
            saw_success_banner = true;
        }
        if escaped && saw_success_banner {
            break;
        }
    }
    assert!(escaped, "successful native Flee must report step.escaped");
    assert!(
        saw_success_banner,
        "successful native Flee must show lang.txt FleeSuccess banner on [CBUI+0x430]"
    );
    assert!(host.blocked().is_none());
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_trial_native_wheel_ai_window_toggles_confirms_and_auto_attacks() {
    use crate::openpal3::{
        combat::{timeline::READY_THRESHOLD, ui_skin::BattleUiSkin},
        scene::mechanism_tests::UnusedFactory,
    };
    use radiance::imgui::TextureResolver;
    use radiance_scripting::services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache};
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| if slot == 0 { "101" } else { "B06" }.to_owned());
    let mut host = live_admission_host(assets.clone(), 0, 0);
    for slot in 1..ACTOR_SLOTS {
        host.commands
            .battle_mut_for_test()
            .timeline_mut()
            .set_progress(slot, 0, 0, false);
    }
    host.enable_trial_casting(&assets).unwrap();
    host.set_ui_skin(skin, &models).unwrap();
    let actor0 = host.commands.battle().actor(0).unwrap();
    assert!(!actor0.ai.enabled);
    host.commands
        .battle_mut_for_test()
        .timeline_mut()
        .set_progress(0, READY_THRESHOLD, 0, false);
    assert!(host.select_source(0));

    let ui_manager = crate::test_imgui::ui_manager();
    let ctx = ui_manager.imgui_context();
    ctx.context_mut().set_ini_filename(None);
    ctx.context_mut().fonts().build_rgba32_texture();
    ctx.context_mut().io_mut().display_size = [800., 600.];
    ctx.context_mut().io_mut().delta_time = 1. / 60.;
    ctx.context_mut().io_mut().config_input_trickle_event_queue = false;
    let click_at = |ctx: &Rc<radiance::imgui::ImguiContext>,
                    host: &mut BattlePresentationHost,
                    pos: [f32; 2]| {
        for frame in 0..=5 {
            ctx.context_mut().io_mut().mouse_pos = pos;
            ctx.context_mut().io_mut().mouse_down[0] = (1..=2).contains(&frame);
            ui_frame(&ui_manager, |manager| host.draw_ui(manager, &models));
            ctx.context_mut().render();
        }
    };

    // 1) Click native wheel button[5] ("ai"): origin [10, 225] + center [42, 144] = [52, 369].
    click_at(&ctx, &mut host, [52., 369.]);
    assert!(
        host.ui.selecting_ai(),
        "clicking native wheel button[5] must open CBAIWindow"
    );
    assert_eq!(
        host.ui.ai_toggles(),
        [false, false, false, false, true, false]
    );

    // 2) Click master AI toggle (`0xdb`): AI_WINDOW_PANEL [14, 316] + center [114.5, 110.5] = [128.5, 426.5].
    click_at(&ctx, &mut host, [128.5, 426.5]);
    assert_eq!(
        host.ui.ai_toggles(),
        [true, false, false, false, true, true],
        "enabling master AI must also force Attack toggle ON"
    );

    // 3) Click OK button (`0xdc`): AI_WINDOW_PANEL [14, 316] + center [81, 140] = [95, 456].
    click_at(&ctx, &mut host, [95., 456.]);
    assert!(!host.ui.selecting_ai());

    // Advance host: SetAi is applied and ready AI-controlled actor 0 automatically queues Attack.
    host.advance(1. / 60.).unwrap();
    let ai = host.commands.battle().actor(0).unwrap().ai;
    assert!(ai.enabled && ai.attack && !ai.negative);
    assert!(
        host.queued[0].is_some() || !host.actor_idle()[0],
        "ready party actor with AI enabled + attack ON must auto-queue a basic attack"
    );
    assert!(host.blocked().is_none());
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; exercises native command-wheel button[4] (Lineup) drag/drop and arena repositioning"]
fn shipped_trial_native_wheel_lineup_window_swaps_formation_and_updates_arena() {
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let mut host = live_admission_host(assets.clone(), 0, 0);
    assert!(
        host.commands
            .battle_mut_for_test()
            .swap_party_formation(0, 1)
    );
    assert!(
        host.commands
            .battle_mut_for_test()
            .swap_party_formation(4, 4)
    );
    host.arena.sync_party_formations(host.commands.battle());
    host.commands
        .battle_mut_for_test()
        .timeline_mut()
        .set_progress(4, 0, 0, false);
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        match slot {
            0 => "101",
            4 => "102",
            _ => "B06",
        }
        .to_owned()
    });
    host.set_ui_skin(skin, &models).unwrap();
    let names: [String; ACTOR_SLOTS] = std::array::from_fn(|slot| format!("r{slot}"));
    let ui_manager = crate::test_imgui::ui_manager();
    let ctx = ui_manager.imgui_context();
    ctx.context_mut().set_ini_filename(None);
    ctx.context_mut().io_mut().display_size = [800., 600.];
    ctx.context_mut().io_mut().config_input_trickle_event_queue = false;
    ctx.context_mut().fonts().build_rgba32_texture();

    let initial_formation = host.commands.battle().actor(0).unwrap().formation;
    let initial_pos = host.arena.rest_positions[0].unwrap();
    let other_actor = host.arena.actor(4).unwrap();
    let unrelated_pos = other_actor.transform().borrow().position();
    let target_formation = if initial_formation == 6 { 1 } else { 6 };

    // Select ready actor 0 on the native wheel.
    host.advance(1. / 60.).unwrap();
    assert_eq!(host.ui.selected_source(), Some(0));

    let draw_frame = |ctx: &Rc<radiance::imgui::ImguiContext>,
                      host: &mut BattlePresentationHost,
                      pos: [f32; 2],
                      left_down: bool,
                      right_down: bool| {
        ctx.context_mut().io_mut().mouse_pos = pos;
        ctx.context_mut().io_mut().mouse_down[0] = left_down;
        ctx.context_mut().io_mut().mouse_down[1] = right_down;
        ctx.context_mut().io_mut().delta_time = 1. / 60.;
        ui_frame(&ui_manager, |manager| host.draw_ui(manager, &names));
        ctx.context_mut().render();
    };

    // 1) Click native wheel button[4] ("lineup"): origin [10, 225] + center [42, 215] = [52, 440].
    for frame in 0..=5 {
        draw_frame(
            &ctx,
            &mut host,
            [52., 440.],
            (1..=2).contains(&frame),
            false,
        );
    }
    assert!(
        host.ui.selecting_lineup(),
        "clicking native wheel button[4] must open CBLineupWindow"
    );

    // 2) Drag actor 0 from its initial formation slot rect to target_formation slot rect and release.
    let src_rect = super::super::ui_skin::LINEUP_SLOT_RECTS[(initial_formation - 1) as usize];
    let dst_rect = super::super::ui_skin::LINEUP_SLOT_RECTS[(target_formation - 1) as usize];
    let panel = super::super::ui_skin::LINEUP_WINDOW_PANEL;
    let src_pt = [
        panel[0] + (src_rect[0] + src_rect[2]) * 0.5,
        panel[1] + (src_rect[1] + src_rect[3]) * 0.5,
    ];
    let dst_pt = [
        panel[0] + (dst_rect[0] + dst_rect[2]) * 0.5,
        panel[1] + (dst_rect[1] + dst_rect[3]) * 0.5,
    ];
    draw_frame(&ctx, &mut host, src_pt, false, false);
    draw_frame(&ctx, &mut host, src_pt, true, false);
    draw_frame(&ctx, &mut host, src_pt, true, false);
    draw_frame(&ctx, &mut host, dst_pt, true, false);
    for _ in 0..3 {
        draw_frame(&ctx, &mut host, dst_pt, false, false);
    }

    // The logical slot changes immediately; the actor runs to its new rest position.
    host.advance(1. / 60.).unwrap();
    assert_eq!(
        host.commands.battle().actor(0).unwrap().formation,
        target_formation
    );
    let updated_pos = host.arena.rest_positions[0].unwrap();
    assert_ne!(
        (updated_pos.x, updated_pos.z),
        (initial_pos.x, initial_pos.z),
        "arena rest position must update after Lineup formation swap"
    );
    assert!(
        host.ui.selecting_lineup(),
        "CBLineupWindow must stay open after swap until right-click cancel"
    );
    let hero = host.arena.actor(0).unwrap();
    let controller = RoleController::get_role_controller(hero.clone()).unwrap();
    let role = controller.inner::<RoleController>();
    let position = |actor: &crosscom::ComRc<radiance::comdef::IEntity>| {
        let pos = actor.transform().borrow().position();
        [pos.x, pos.y, pos.z]
    };
    assert_ne!(
        position(&hero),
        [initial_pos.x, initial_pos.y, initial_pos.z]
    );
    assert_ne!(
        position(&hero),
        [updated_pos.x, updated_pos.y, updated_pos.z]
    );
    assert_eq!(
        position(&other_actor),
        [unrelated_pos.x, unrelated_pos.y, unrelated_pos.z]
    );
    assert_eq!(role.active_animation_name(), "z03");
    assert!(!host.actor_idle()[0]);
    assert_eq!(host.queue_attack_command(0, 5), Err(CommandError::NotReady));
    host.advance(1. / 60.).unwrap();
    assert!(host.ui.selecting_lineup());

    // A second drag can change the destination without snapping a moving actor.
    let ready = host.commands.battle().timeline().meter(0).unwrap().ready;
    assert!(host.ui.request_lineup_swap(&host.commands, 0, 4));
    host.advance(1. / 60.).unwrap();
    assert_eq!(
        host.commands.battle().actor(4).unwrap().formation,
        target_formation
    );
    assert!(host.lineup_in_motion(0) && host.lineup_in_motion(4));
    assert_ne!(
        position(&other_actor),
        [unrelated_pos.x, unrelated_pos.y, unrelated_pos.z]
    );
    assert_ne!(
        position(&hero),
        [unrelated_pos.x, unrelated_pos.y, unrelated_pos.z]
    );

    // Closing unlocks the selector but does not stop the running actors.
    for frame in 0..=5 {
        draw_frame(&ctx, &mut host, dst_pt, false, (1..=2).contains(&frame));
    }
    assert!(!host.ui.selecting_lineup());
    assert_eq!(host.ui.selected_source(), None);
    assert!(!host.select_source(0));
    for _ in 0..120 {
        host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
        if !host.lineup_in_motion(0) && !host.lineup_in_motion(4) {
            break;
        }
    }
    assert!(host.arena.actor_at_rest(0).unwrap());
    assert!(host.arena.actor_at_rest(4).unwrap());
    assert_eq!(role.active_animation_name(), "z04");
    assert_eq!(
        host.commands.battle().timeline().meter(0).unwrap().ready,
        ready
    );
    host.advance(1. / 60.).unwrap();
    assert_eq!(host.ui.selected_source(), Some(0));
    assert!(host.blocked().is_none());
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; exercises native command-wheel button[7] (Protect) window open/toggle/confirm"]
fn shipped_trial_native_wheel_protect_window_requires_center_formation_and_updates_target() {
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let mut host = live_admission_host(assets.clone(), 0, 0);
    // Add a live heroine in slot 1 (Xuejian) with favorability and place hero in formation 1 initially.
    {
        use crate::openpal3::{
            combat::battle::PhysicalActor,
            states::stats::{Attributes, Resources},
        };
        let battle = host.commands.battle_mut_for_test();
        battle.actor_mut_for_test(0).unwrap().formation = 1;
        let mut xuejian = PhysicalActor::new(
            5,
            Attributes {
                hp: 100,
                ..Attributes::default()
            },
            Resources {
                hp: 10,
                qi: 0,
                mp: 10,
            },
        );
        xuejian.formation = 2;
        xuejian.favor = 80;
        battle.set_actor_for_test(1, Some(xuejian));
    }
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        match slot {
            0 => "101",
            1 => "104",
            4 => "102",
            _ => "B06",
        }
        .to_owned()
    });
    host.set_ui_skin(skin, &models).unwrap();
    let names: [String; ACTOR_SLOTS] = std::array::from_fn(|slot| format!("r{slot}"));
    let ui_manager = crate::test_imgui::ui_manager();
    let ctx = ui_manager.imgui_context();
    ctx.context_mut().set_ini_filename(None);
    ctx.context_mut().io_mut().display_size = [800., 600.];
    ctx.context_mut().io_mut().delta_time = 1. / 60.;
    ctx.context_mut().io_mut().config_input_trickle_event_queue = false;
    ctx.context_mut().fonts().build_rgba32_texture();
    host.advance(1. / 60.).unwrap();
    assert_eq!(host.ui.selected_source(), Some(0));

    let draw_frame = |ctx: &Rc<radiance::imgui::ImguiContext>,
                      host: &mut BattlePresentationHost,
                      pos: [f32; 2],
                      left: bool,
                      right: bool| {
        let mut raw_context = ctx.context_mut();
        let io = raw_context.io_mut();
        io.add_mouse_pos_event(pos);
        io.add_mouse_button_event(imgui::MouseButton::Left, left);
        io.add_mouse_button_event(imgui::MouseButton::Right, right);
        ui_frame(&ui_manager, |manager| host.draw_ui(manager, &names));
        ctx.context_mut().render();
    };
    let click_at = |ctx: &Rc<radiance::imgui::ImguiContext>,
                    host: &mut BattlePresentationHost,
                    pos: [f32; 2]| {
        for frame in 0..=5 {
            draw_frame(ctx, host, pos, (1..=2).contains(&frame), false);
        }
    };

    // 1) With hero in formation 1 (not center 6), clicking button[7] (Protect) must NOT open CBProtectWindow.
    // COMMAND_PANEL [10, 225] + protect rect [90, 121, 136, 167] center [113, 144] = [123, 369].
    let wheel_protect = [123., 369.];
    draw_frame(&ctx, &mut host, [0., 0.], false, false);
    click_at(&ctx, &mut host, wheel_protect);
    assert!(
        !host.ui.selecting_protect(),
        "Protect button[7] must be disabled when hero is not in center formation 6"
    );

    // 2) Move hero to center formation 6; clicking button[7] opens CBProtectWindow.
    assert!(host.commands.swap_party_formation(0, 6));
    click_at(&ctx, &mut host, wheel_protect);
    assert!(
        host.ui.selecting_protect(),
        "clicking native wheel button[7] in formation 6 must open CBProtectWindow"
    );

    // 3) Click heroine row 0 (slot 1 Xuejian): PROTECT_WINDOW_PANEL [10, 271] + [37, 57, 69, 89] center [53, 73] = [63, 344].
    click_at(&ctx, &mut host, [63., 344.]);
    assert_eq!(host.ui.protect_choice(), Some(1));

    // 4) Click OK button (`0x11a`): PROTECT_WINDOW_PANEL [10, 271] + [68, 170, 160, 196] center [114, 183] = [124, 454].
    click_at(&ctx, &mut host, [124., 454.]);
    assert!(!host.ui.selecting_protect());
    host.advance(1. / 60.).unwrap();
    assert_eq!(host.commands.protect_target(), Some(1));
    assert!(host.commands.battle().can_protect_role(1));
    assert!(host.blocked().is_none());
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_trial_native_wheel_skill_window_opens_hovers_and_cancels() {
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let mut host = live_admission_host(assets.clone(), 0, 0);
    // Teach hero (slot 0) a shipped `kind == 0` skill (4101 飞龙探云手).
    let data = assets.stats_data();
    assert!(
        host.commands
            .battle_mut_for_test()
            .party_magic_mut_for_test()
            .learn(0, 4101, &data)
    );
    host.ui.enable_player_spells(data);

    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        match slot {
            0 => "101",
            4 => "102",
            _ => "B06",
        }
        .to_owned()
    });
    host.set_ui_skin(skin, &models).unwrap();
    let names: [String; ACTOR_SLOTS] = std::array::from_fn(|slot| format!("r{slot}"));
    let ui_manager = crate::test_imgui::ui_manager();
    let ctx = ui_manager.imgui_context();
    ctx.context_mut().set_ini_filename(None);
    ctx.context_mut().io_mut().display_size = [800., 600.];
    ctx.context_mut().io_mut().delta_time = 1. / 60.;
    ctx.context_mut().io_mut().config_input_trickle_event_queue = false;
    ctx.context_mut().fonts().build_rgba32_texture();
    host.advance(1. / 60.).unwrap();
    assert_eq!(host.ui.selected_source(), Some(0));

    let draw_frame = |ctx: &Rc<radiance::imgui::ImguiContext>,
                      host: &mut BattlePresentationHost,
                      pos: [f32; 2],
                      left: bool,
                      right: bool| {
        let mut raw_context = ctx.context_mut();
        let io = raw_context.io_mut();
        io.add_mouse_pos_event(pos);
        io.add_mouse_button_event(imgui::MouseButton::Left, left);
        io.add_mouse_button_event(imgui::MouseButton::Right, right);
        ui_frame(&ui_manager, |manager| host.draw_ui(manager, &names));
        assert!(ctx.context_mut().render().total_vtx_count > 0);
    };
    let click_at = |ctx: &Rc<radiance::imgui::ImguiContext>,
                    host: &mut BattlePresentationHost,
                    pos: [f32; 2]| {
        for frame in 0..=5 {
            draw_frame(ctx, host, pos, (1..=2).contains(&frame), false);
        }
    };

    // Wheel button[1] ("skill"): COMMAND_PANEL [10, 225] + button [57, 97, 103, 143] -> center [90, 345].
    click_at(&ctx, &mut host, [90., 345.]);
    assert!(host.ui.selecting_skill());
    assert_eq!(host.ui.skill_description(), "");

    // Hover row 0 in CBSkillList: SKILL_PANEL [5, 237] + SKILL_LIST [39, 110] + (50, 12) = [94, 359].
    draw_frame(&ctx, &mut host, [94., 359.], false, false);
    draw_frame(&ctx, &mut host, [94., 359.], false, false);
    assert!(
        !host.ui.skill_description().is_empty(),
        "hovering 4101 must populate its `$`-stripped description"
    );

    // Right-click cancels CBSkillList and returns to the command wheel.
    draw_frame(&ctx, &mut host, [94., 359.], false, true);
    draw_frame(&ctx, &mut host, [94., 359.], false, true);
    draw_frame(&ctx, &mut host, [94., 359.], false, false);
    assert!(!host.ui.selecting_skill());
    assert!(host.blocked().is_none());
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_trial_native_wheel_item_window_switches_tabs_hovers_and_cancels() {
    use crate::openpal3::states::inventory::InventoryState;
    use radiance_scripting::{
        TextureResolver,
        services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache},
    };
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let mut host = live_admission_host(assets.clone(), 0, 0);
    let data = assets.stats_data();
    let mut inventory = InventoryState::default();
    // Add one shipped recovery item (category 1, HP > 0) and one shipped attack item (category 2).
    let recover_id = data
        .items()
        .find(|def| super::super::spell_selection::item_matches_tab(0, def))
        .expect("shipped PAL3 GDB must have a recovery item")
        .id;
    let attack_id = data
        .items()
        .find(|def| super::super::spell_selection::item_matches_tab(1, def))
        .expect("shipped PAL3 GDB must have an attack item")
        .id;
    inventory.add_stack(recover_id, 3);
    inventory.add_stack(attack_id, 2);
    host.ui.enable_player_spells(data);
    host.ui.set_inventory(inventory);

    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let models = std::array::from_fn(|slot| {
        match slot {
            0 => "101",
            4 => "102",
            _ => "B06",
        }
        .to_owned()
    });
    host.set_ui_skin(skin, &models).unwrap();
    let names: [String; ACTOR_SLOTS] = std::array::from_fn(|slot| format!("r{slot}"));
    let ui_manager = crate::test_imgui::ui_manager();
    let ctx = ui_manager.imgui_context();
    ctx.context_mut().set_ini_filename(None);
    ctx.context_mut().io_mut().display_size = [800., 600.];
    ctx.context_mut().io_mut().delta_time = 1. / 60.;
    ctx.context_mut().io_mut().config_input_trickle_event_queue = false;
    ctx.context_mut().fonts().build_rgba32_texture();
    host.advance(1. / 60.).unwrap();
    assert_eq!(host.ui.selected_source(), Some(0));

    let draw_frame = |ctx: &Rc<radiance::imgui::ImguiContext>,
                      host: &mut BattlePresentationHost,
                      pos: [f32; 2],
                      left: bool,
                      right: bool| {
        let mut raw_context = ctx.context_mut();
        let io = raw_context.io_mut();
        io.add_mouse_pos_event(pos);
        io.add_mouse_button_event(imgui::MouseButton::Left, left);
        io.add_mouse_button_event(imgui::MouseButton::Right, right);
        ui_frame(&ui_manager, |manager| host.draw_ui(manager, &names));
        assert!(ctx.context_mut().render().total_vtx_count > 0);
    };
    let click_at = |ctx: &Rc<radiance::imgui::ImguiContext>,
                    host: &mut BattlePresentationHost,
                    pos: [f32; 2]| {
        for frame in 0..=5 {
            draw_frame(ctx, host, pos, (1..=2).contains(&frame), false);
        }
    };

    // Wheel button[3] ("item"): COMMAND_PANEL [10, 225] + button [56, 208, 102, 254] -> center [89, 456].
    click_at(&ctx, &mut host, [89., 456.]);
    assert!(host.ui.selecting_item());
    assert_eq!(host.ui.item_tab(), 0);

    // Hover row 0 in CBItemList: ITEM_PANEL [6, 278] + ITEM_LIST [39, 78] + (50, 12) = [95, 368].
    draw_frame(&ctx, &mut host, [95., 368.], false, false);
    draw_frame(&ctx, &mut host, [95., 368.], false, false);
    assert!(
        !host.ui.item_description().is_empty(),
        "hovering shipped recovery item must populate its `$`-stripped description"
    );

    // Click tab 1 ("attack"): ITEM_PANEL [6, 278] + tab1 [72, 27, 104, 59] -> [94, 321].
    click_at(&ctx, &mut host, [94., 321.]);
    assert_eq!(host.ui.item_tab(), 1);
    assert_eq!(host.ui.item_description(), "");

    // Right-click cancels CBItemList and returns to the command wheel.
    draw_frame(&ctx, &mut host, [95., 368.], false, true);
    draw_frame(&ctx, &mut host, [95., 368.], false, true);
    draw_frame(&ctx, &mut host, [95., 368.], false, false);
    assert!(!host.ui.selecting_item());
    assert!(host.blocked().is_none());
    host.arena.scene.unload();
}

#[test]
fn packet_audio_item_pose_uses_title_specific_recovery_and_bead_rules() {
    let mut item = ItemDefinition {
        category: 1,
        ..Default::default()
    };
    item.modes[2] = 2;
    assert!(!item_uses_recovery_pose(GameType::PAL3, &item));
    assert!(item_uses_recovery_pose(GameType::PAL3A, &item));

    item.modes[2] = 0;
    item.conditions[23] = 1;
    item.conditions[24] = 2;
    assert!(!item_uses_recovery_pose(GameType::PAL3A, &item));
    item.conditions[25] = 2;
    assert!(item_uses_recovery_pose(GameType::PAL3A, &item));
    item.modes[0] = 2;
    assert!(item_uses_recovery_pose(GameType::PAL3, &item));
    item.category = 2;
    assert!(!item_uses_recovery_pose(GameType::PAL3A, &item));

    assert!(item_attack_pose_audio(GameType::PAL3, 6125).is_none());
    assert!(item_attack_pose_audio(GameType::PAL3A, 6124).is_none());
    assert_eq!(
        item_attack_pose_audio(GameType::PAL3A, 6125).unwrap().name,
        "we033"
    );
}

#[test]
fn skill_action_clip_matches_native_pal3_and_pal3a_tables() {
    assert_eq!(
        skill_action_clip(crate::GameType::PAL3, CombatActionClips::PAL3, 4101),
        ("z10", Some("z09"))
    );
    assert_eq!(
        skill_action_clip(crate::GameType::PAL3, CombatActionClips::PAL3, 4102),
        ("z09", None)
    );
    assert_eq!(
        skill_action_clip(crate::GameType::PAL3A, CombatActionClips::PAL3A, 4106),
        ("z18", Some("z17"))
    );
    assert_eq!(
        skill_action_clip(crate::GameType::PAL3A, CombatActionClips::PAL3A, 4506),
        ("z171", Some("z17"))
    );
    assert_eq!(
        skill_action_clip(crate::GameType::PAL3A, CombatActionClips::PAL3A, 4101),
        ("z17", None)
    );
}

#[test]
#[ignore = "requires original assets via PAL3_ASSET_PATH"]
fn shipped_player_skill_and_item_play_native_clips_and_hit_reactions() {
    use super::super::magic::SpellTargets;
    use crate::openpal3::states::{inventory::InventoryState, magic::MagicState};

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let data = assets.stats_data();
    let mut host = casting_host(assets.clone(), 0);
    let actors = std::array::from_fn(|slot| {
        host.commands
            .battle()
            .actor(slot)
            .cloned()
            .map(|mut actor| {
                if slot == 0 {
                    actor.vitals.current.qi = 100;
                    actor.vitals.maximum.qi = 100;
                    actor.vitals.current.mp = 200;
                    actor.vitals.maximum.mp = 200;
                    actor.vitals.current.hp = 10;
                } else if slot == 5 {
                    actor.vitals.current.hp = 9999;
                    actor.vitals.maximum.hp = 9999;
                }
                actor
            })
    });
    let mut magic = MagicState::default();
    assert!(magic.learn(0, 4101, &data));
    assert!(magic.learn(0, 4103, &data));
    host.commands = BattleCommands::new(
        BattleState::new(actors, Opening::PartyReady, 6, 0).with_party_magic(magic),
    );
    host.commands.set_running(true);
    host.time = host.commands.battle().timeline().time();
    host.enable_trial_casting(&assets).unwrap();
    let recover_item_id = data
        .items()
        .find(|item| {
            item.category == 1
                && item.use_scope == 1
                && (item.use_context & 1) != 0
                && item.amounts[0] > 0
        })
        .expect("shipped PAL3 must include a single-target HP recovery item")
        .id;
    let attack_item_id = data
        .items()
        .find(|item| {
            item.category == 2
                && item.use_scope == 3
                && (item.use_context & 1) != 0
                && item.amounts[0] < 0
        })
        .expect("shipped PAL3 must include a single-target attack item")
        .id;
    let mut inventory = InventoryState::default();
    inventory.add_stack(recover_item_id, 2);
    inventory.add_stack(attack_item_id, 2);
    host.set_inventory(inventory.clone());

    // 1. Recovery item plays PAL3 `use_item_recover` ("z11") and returns to idle.
    let item_id = host
        .commands
        .queue_player_item(
            0,
            recover_item_id,
            SpellTargets::Single(0),
            &inventory,
            &data,
        )
        .unwrap();
    host.queued[0] = Some(item_id);
    let mut saw_item_clip = false;
    let mut saw_busy = false;
    for _ in 0..600 {
        let _ = host.advance(1. / 60.).unwrap();
        let role = RoleController::get_role_controller(host.arena.actor(0).unwrap()).unwrap();
        let active = role.inner::<RoleController>().active_animation_name();
        if active == "z11" {
            saw_item_clip = true;
            if !host.actor_idle()[0] {
                saw_busy = true;
            }
        }
        host.arena.scene.update(1. / 60.);
        if saw_item_clip && !host.has_pending_presentations() {
            break;
        }
    }
    assert!(saw_item_clip, "recovery item must play z11");
    assert!(saw_busy, "caster must report !actor_idle while playing z11");
    assert!(!host.has_pending_presentations());
    assert!(host.actor_idle()[0]);

    // 2. Attack item plays PAL3 `use_item_attack` ("z12") and triggers enemy hit reaction.
    host.commands
        .battle_mut_for_test()
        .timeline_mut()
        .set_progress(0, super::super::timeline::READY_THRESHOLD, 0, false);
    let _ = host.advance(1. / 60.).unwrap();
    host.arena.scene.update(1. / 60.);
    let atk_item_id = host
        .commands
        .queue_player_item(
            0,
            attack_item_id,
            SpellTargets::Single(5),
            &inventory,
            &data,
        )
        .unwrap();
    host.queued[0] = Some(atk_item_id);
    let mut saw_atk_item_clip = false;
    let mut saw_enemy_reaction = false;
    let mut attack_cues = 0;
    for _ in 0..600 {
        let step = host.advance(1. / 60.).unwrap();
        attack_cues += step
            .effect_audio
            .iter()
            .filter(|cue| cue.name == "we033")
            .count();
        let role = RoleController::get_role_controller(host.arena.actor(0).unwrap()).unwrap();
        if role.inner::<RoleController>().active_animation_name() == "z12" {
            saw_atk_item_clip = true;
        }
        if step.reactions.iter().any(|(slot, _)| *slot == 5) {
            saw_enemy_reaction = true;
        }
        host.arena.scene.update(1. / 60.);
        if saw_atk_item_clip && !host.has_pending_presentations() {
            break;
        }
    }
    assert!(saw_atk_item_clip, "attack item must play z12");
    assert_eq!(attack_cues, 1);
    assert!(
        saw_enemy_reaction,
        "damaging attack item must trigger target hit reaction"
    );
    assert!(!host.has_pending_presentations());

    // 3. Skill 4101 (飞龙探云手) plays PAL3 `skill2` ("z10") per 0x50f0b2.
    host.commands
        .battle_mut_for_test()
        .timeline_mut()
        .set_progress(0, super::super::timeline::READY_THRESHOLD, 0, false);
    let _ = host.advance(1. / 60.).unwrap();
    host.arena.scene.update(1. / 60.);
    let steal_id = host
        .commands
        .queue_player_skill(0, 4101, SpellTargets::Single(5), Some(&inventory), &data)
        .unwrap();
    host.queued[0] = Some(steal_id);
    let mut saw_skill2_clip = false;
    for _ in 0..600 {
        let _ = host.advance(1. / 60.).unwrap();
        let role = RoleController::get_role_controller(host.arena.actor(0).unwrap()).unwrap();
        if role.inner::<RoleController>().active_animation_name() == "z10" {
            saw_skill2_clip = true;
        }
        host.arena.scene.update(1. / 60.);
        if saw_skill2_clip && !host.has_pending_presentations() {
            break;
        }
    }
    assert!(saw_skill2_clip, "PAL3 skill 4101 must play z10");
    assert!(!host.has_pending_presentations());

    // 4. Skill 4103 plays PAL3 `skill1` ("z09").
    host.commands
        .battle_mut_for_test()
        .timeline_mut()
        .set_progress(0, super::super::timeline::READY_THRESHOLD, 0, false);
    let _ = host.advance(1. / 60.).unwrap();
    host.arena.scene.update(1. / 60.);
    let skill_id = host
        .commands
        .queue_player_skill(0, 4103, SpellTargets::Single(5), Some(&inventory), &data)
        .unwrap();
    host.queued[0] = Some(skill_id);
    let caster_resources = |host: &BattlePresentationHost| {
        let current = host.commands.battle().actor(0).unwrap().vitals.current;
        (current.qi, current.mp)
    };
    let before = caster_resources(&host);
    let impact_delay = assets.combat_effect_links().get(4103).unwrap().effect_time;
    let mut started_at = None;
    let mut spent_at = None;
    let mut saw_skill1_clip = false;
    for _ in 0..600 {
        let _ = host.advance(1. / 60.).unwrap();
        let role = RoleController::get_role_controller(host.arena.actor(0).unwrap()).unwrap();
        if role.inner::<RoleController>().active_animation_name() == "z09" {
            saw_skill1_clip = true;
            started_at.get_or_insert(host.time);
        }
        if caster_resources(&host) != before {
            spent_at.get_or_insert(host.time);
        }
        host.arena.scene.update(1. / 60.);
        if saw_skill1_clip && !host.has_pending_presentations() {
            break;
        }
    }
    assert!(saw_skill1_clip, "PAL3 skill 4103 must play z09");
    let elapsed = spent_at.expect("skill must spend resources") - started_at.unwrap();
    assert!((impact_delay..=impact_delay + 1. / 60.).contains(&elapsed));
    let skill = data.magic(4103).unwrap();
    assert_eq!(
        caster_resources(&host),
        (before.0 - skill.qi_cost, before.1 - skill.mp_cost)
    );
    assert!(!host.has_pending_presentations());
    assert!(host.blocked().is_none());
    host.arena.scene.unload();
}

#[test]
fn selection_highlight_pulse_matches_native_pal3_and_pal3a_constants() {
    // Native `PAL3unpacked.exe` `0x50a0d9..0x50a100` (`7.8`, `0.35`, `0.65`)
    // and `PAL3Aunpacked.exe` (`0x15daf0`/`0x15daec`/`0x15dae8`).
    assert!((BattlePresentationHost::selection_highlight_pulse(0.0) - 0.65).abs() < 1e-6);
    let peak_t = std::f32::consts::FRAC_PI_2 / 7.8;
    let trough_t = (3.0 * std::f32::consts::FRAC_PI_2) / 7.8;
    assert!((BattlePresentationHost::selection_highlight_pulse(peak_t) - 1.0).abs() < 1e-5);
    assert!((BattlePresentationHost::selection_highlight_pulse(trough_t) - 0.30).abs() < 1e-5);
}

#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_target_selection_highlights_single_and_group_actors_and_clears() {
    use radiance::imgui::TextureResolver;
    use radiance_scripting::services::{sprite::SpriteUploader, texture_cache::ImguiTextureCache};
    use std::cell::RefCell;

    struct Textures;
    impl TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let cache = ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let data = assets.stats_data();
    let mut host = casting_host(assets, 0);
    let models: [String; ACTOR_SLOTS] = std::array::from_fn(|slot| match slot {
        0 => "101".to_string(),
        1 => "104".to_string(),
        2 => "105".to_string(),
        3 => "106".to_string(),
        4 => "107".to_string(),
        _ => host
            .commands
            .battle()
            .actor(slot)
            .and_then(|actor| actor.role_id)
            .and_then(|id| data.combat_role(id))
            .map(|role| role.model.clone())
            .unwrap_or_default(),
    });
    host.set_ui_skin(skin, &models).unwrap();
    while !host.entry_finished() {
        let _ = host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
    }
    host.commands
        .battle_mut_for_test()
        .timeline_mut()
        .set_progress(0, super::super::timeline::READY_THRESHOLD, 0, false);
    let _ = host.advance(1. / 60.).unwrap();
    host.arena.scene.update(1. / 60.);

    let names: [String; ACTOR_SLOTS] = std::array::from_fn(|i| format!("actor_{i}"));
    let ui_manager = crate::test_imgui::ui_manager();
    let ctx = ui_manager.imgui_context();
    ctx.context_mut().set_ini_filename(None);
    ctx.context_mut().fonts().build_rgba32_texture();
    ctx.context_mut().io_mut().display_size = [800.0, 600.0];
    ctx.context_mut().io_mut().delta_time = 1.0 / 60.0;

    // 1. When slot 0 is ready and auto-selected, slot 0 is highlighted.
    {
        ui_frame(&ui_manager, |manager| host.draw_ui(manager, &names));
    }
    let _ = ctx.context_mut().render();
    let mut expected_source = [false; ACTOR_SLOTS];
    expected_source[0] = true;
    assert_eq!(host.selected_actor_highlights(), expected_source);

    // 2. Single-target attack selection highlights the targeted enemy slot (slot 5).
    assert!(host.ui.begin_attack(&host.commands));
    {
        ui_frame(&ui_manager, |manager| host.draw_ui(manager, &names));
    }
    let _ = ctx.context_mut().render();
    let mut expected = [false; ACTOR_SLOTS];
    expected[5] = true;
    assert_eq!(host.selected_actor_highlights(), expected);

    // 3. Cancelling selection clears all actor highlights.
    host.cancel_selection();
    assert_eq!(host.selected_actor_highlights(), [false; ACTOR_SLOTS]);
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires local shipped PAL3 and PAL3A assets"]
fn shipped_combined_508_ui_submits_linked_groups_before_impact_and_restores_layout() {
    for (game, path, source, party, clip, effect, delay) in [
        (
            crate::GameType::PAL3,
            "PAL3_ASSET_PATH",
            0,
            [101, 104, 106, 107, 0],
            "z06",
            445,
            14.,
        ),
        (
            crate::GameType::PAL3A,
            "PAL3A_ASSET_PATH",
            1,
            [101, 102, 0, 0, 105],
            "z08",
            1009,
            9.,
        ),
    ] {
        verify_shipped_combined_presentation(game, path, 508, source, party, clip, effect, delay);
    }
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_combined_skill_501_presents_and_hits_all_enemies() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3,
        "PAL3_ASSET_PATH",
        501,
        0,
        [101, 104, 0, 0, 0],
        "z06",
        439,
        11.,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_combined_pal3a_skill_501_presents_with_dying_partner() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3A,
        "PAL3A_ASSET_PATH",
        501,
        0,
        [101, 0, 103, 0, 0],
        "z08",
        962,
        11.,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_combined_skill_502_presents_with_dying_partner() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3,
        "PAL3_ASSET_PATH",
        502,
        0,
        [101, 0, 106, 0, 0],
        "z06",
        440,
        12.,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_combined_pal3a_skill_502_presents_with_speed_up() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3A,
        "PAL3A_ASSET_PATH",
        502,
        0,
        [101, 102, 0, 0, 0],
        "z08",
        969,
        6.5,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_combined_skill_503_presents_and_heals_all_allies() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3,
        "PAL3_ASSET_PATH",
        503,
        4,
        [101, 0, 0, 107, 102],
        "z06",
        441,
        7.,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_combined_pal3a_spell_503_presents_with_defense_up() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3A,
        "PAL3A_ASSET_PATH",
        503,
        1,
        [0, 102, 103, 0, 0],
        "z08",
        978,
        10.5,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_combined_skill_504_presents_with_both_partner_buffs() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3,
        "PAL3_ASSET_PATH",
        504,
        0,
        [101, 104, 106, 0, 0],
        "z06",
        442,
        12.,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_combined_pal3a_skill_504_presents_with_dying_partner() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3A,
        "PAL3A_ASSET_PATH",
        504,
        3,
        [0, 0, 103, 104, 0],
        "z08",
        985,
        10.,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_combined_skill_505_presents_and_respects_physical_barrier() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3,
        "PAL3_ASSET_PATH",
        505,
        2,
        [101, 104, 106, 0, 0],
        "z06",
        449,
        11.,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_combined_pal3a_skill_505_presents_with_held_partner() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3A,
        "PAL3A_ASSET_PATH",
        505,
        4,
        [0, 102, 0, 0, 105],
        "z08",
        993,
        10.7,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_combined_skill_506_presents_with_both_speed_buffs() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3,
        "PAL3_ASSET_PATH",
        506,
        1,
        [101, 104, 106, 0, 0],
        "z06",
        443,
        11.,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_combined_pal3a_skill_506_presents_with_poisoned_partner() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3A,
        "PAL3A_ASSET_PATH",
        506,
        3,
        [101, 0, 0, 104, 0],
        "z08",
        998,
        11.,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_combined_spell_507_presents_with_three_dying_partners() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3,
        "PAL3_ASSET_PATH",
        507,
        0,
        [101, 104, 106, 0, 102],
        "z06",
        444,
        9.,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_combined_pal3a_skill_507_presents_with_both_speed_buffs() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3A,
        "PAL3A_ASSET_PATH",
        507,
        2,
        [101, 0, 103, 104, 0],
        "z08",
        1014,
        7.5,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_combined_spell_509_presents_against_center_enemy() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3,
        "PAL3_ASSET_PATH",
        509,
        0,
        [101, 104, 0, 107, 102],
        "z06",
        446,
        8.,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_combined_pal3a_spell_509_presents_with_three_attack_buffs() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3A,
        "PAL3A_ASSET_PATH",
        509,
        0,
        [101, 102, 103, 104, 0],
        "z08",
        1020,
        12.,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_combined_spell_510_presents_with_knocked_out_partners() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3,
        "PAL3_ASSET_PATH",
        510,
        0,
        [101, 0, 106, 107, 102],
        "z06",
        447,
        10.,
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_combined_pal3a_spell_510_presents_with_three_dying_partners() {
    verify_shipped_combined_presentation(
        crate::GameType::PAL3A,
        "PAL3A_ASSET_PATH",
        510,
        0,
        [101, 102, 0, 104, 105],
        "z08",
        880,
        10.,
    );
}

fn verify_shipped_combined_presentation(
    game: crate::GameType,
    path: &str,
    move_id: u32,
    source: usize,
    party: [u32; 5],
    clip: &str,
    effect: i32,
    delay: f32,
) {
    use super::super::arena::{ArenaConfig, BattleArena};
    use super::super::battle::{BattleState, PhysicalActor};
    use super::super::camera::EntryCamera;
    use super::super::commands::BattleCommands;
    use super::super::timeline::Opening;

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(std::env::var(path).unwrap(), None)),
        game,
    ));
    let party_attrs = crate::openpal3::states::stats::Attributes {
        hp: 5000,
        qi: 100,
        mp: 5000,
        attack: if move_id == 501 { 350 } else { 120 },
        defense: 60,
        speed: 30,
        luck: 20,
        elements: [0; 5],
    };
    let player = PhysicalActor::new(
        if move_id == 501 { 20 } else { 10 },
        party_attrs,
        crate::openpal3::states::stats::Resources {
            hp: 5000,
            qi: 100,
            mp: 5000,
        },
    );
    let data = assets.stats_data();
    let rule = data
        .combined_actions()
        .iter()
        .find(|rule| rule.id == move_id)
        .unwrap();
    let single_enemy = rule.target_mode == 2;
    let pal3a = game == crate::GameType::PAL3A;
    let pal3a_501 = pal3a && move_id == 501;
    let pal3a_502 = pal3a && move_id == 502;
    let pal3a_503 = pal3a && move_id == 503;
    let pal3a_504 = pal3a && move_id == 504;
    let pal3a_505 = pal3a && move_id == 505;
    let pal3a_506 = pal3a && move_id == 506;
    let pal3a_507 = pal3a && move_id == 507;
    let is_508 = move_id == 508;
    let pal3a_509 = pal3a && move_id == 509;
    let pal3a_510 = pal3a && move_id == 510;
    let pal3_510 = !pal3a && move_id == 510;
    if pal3a_501 {
        assert_eq!(
            (rule.action, rule.target_mode, rule.formations),
            (4103, 3, [2, 3, 0, 0])
        );
    } else if move_id == 501 {
        assert_eq!((rule.action, rule.target_mode), (4102, 3));
    }
    if pal3a_502 {
        assert_eq!((rule.action, rule.target_mode), (4101, 2));
        assert_eq!(rule.formations, [2, 1, 0, 0]);
        assert_eq!(rule.weapons, [2, 3, 0, 0]);
    } else if move_id == 502 {
        assert_eq!((rule.action, rule.target_mode), (4101, 3));
    }
    if pal3a_503 {
        assert_eq!((rule.action, rule.target_mode), (319, 2));
        assert_eq!(rule.formations, [1, 3, 0, 0]);
        assert_eq!(rule.weapons, [3, 6, 0, 0]);
    } else if move_id == 503 {
        assert_eq!((rule.action, rule.target_mode), (4502, 1));
    }
    if pal3a_504 {
        assert_eq!((rule.action, rule.target_mode), (4403, 3));
        assert_eq!(rule.formations, [6, 3, 0, 0]);
        assert_eq!(rule.weapons, [10, 5, 0, 0]);
    } else if move_id == 504 {
        assert_eq!(
            (rule.action, rule.target_mode, rule.formations[0]),
            (4103, 3, 6)
        );
    }
    if pal3a_505 {
        assert_eq!((rule.action, rule.target_mode), (4506, 2));
        assert_eq!(rule.formations, [6, 1, 0, 0]);
        assert_eq!(rule.weapons, [9, 4, 0, 0]);
    } else if move_id == 505 {
        assert_eq!((rule.action, rule.target_mode), (4301, 3));
    }
    if pal3a_506 {
        assert_eq!((rule.action, rule.target_mode), (4402, 2));
        assert_eq!(rule.formations, [2, 5, 0, 0]);
        assert_eq!(rule.weapons, [7, 1, 0, 0]);
    } else if move_id == 506 {
        assert_eq!(
            (rule.action, rule.target_mode, rule.formations[0]),
            (4201, 3, 6)
        );
    }
    if pal3a_507 {
        assert_eq!((rule.action, rule.target_mode), (4305, 3));
        assert_eq!(rule.formations, [6, 2, 5, 0]);
        assert_eq!(rule.weapons, [5, 0, 10, 0]);
    } else if move_id == 507 {
        assert_eq!((rule.action, rule.target_mode), (309, 2));
    }
    if is_508 {
        assert_eq!(
            (rule.action, rule.target_mode),
            (if pal3a { 319 } else { 0 }, 2)
        );
    }
    if pal3a_509 {
        assert_eq!((rule.action, rule.target_mode), (333, 3));
        assert_eq!(rule.formations, [6, 0, 0, 0]);
        assert_eq!(rule.weapons, [0; 4]);
    } else if move_id == 509 {
        assert_eq!((rule.action, rule.target_mode), (325, 2));
    }
    if pal3a_510 {
        assert_eq!((rule.action, rule.target_mode), (331, 3));
        assert_eq!(rule.formations, [6, 0, 0, 0]);
        assert_eq!(rule.weapons, [0; 4]);
    } else if pal3_510 {
        assert_eq!((rule.action, rule.target_mode), (327, 2));
    }
    let heals_allies = rule.target_mode == 1;
    let start_clip = if game == crate::GameType::PAL3A {
        "z03"
    } else {
        "z04"
    };
    let enemy_id = (1000u32..10000)
        .find(|&id| {
            data.combat_role(id).is_some_and(|role| {
                role.kind == 2 && !role.model.is_empty() && role.attributes[0] > 0
            })
        })
        .expect("authored combat enemy must exist");
    let enemy_role = data.combat_role(enemy_id).unwrap();
    let mut enemy5 = player.clone();
    enemy5.role_id = Some(enemy_role.id);
    enemy5.formation = 1;
    let mut enemy10 = enemy5.clone();
    enemy10.formation = 6;
    if pal3a_502 {
        enemy10.is_boss = true;
    }
    if pal3_510 {
        // The self-targeted spell must redirect to the boss, not the higher-HP enemy.
        enemy5.is_boss = true;
        enemy10.vitals.current.hp += 1000;
        enemy10.vitals.maximum.hp += 1000;
    }
    let protected_target = (!pal3a && move_id == 505).then_some(10);
    if let Some(slot) = protected_target {
        assert!(enemy10.set_barrier_condition(slot, 1, true));
    }
    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    let mut dying_partners = Vec::new();
    let mut ko_partners = Vec::new();
    for (slot, &role) in party.iter().enumerate().filter(|(_, role)| **role != 0) {
        let mut actor = player.clone();
        actor.role_id = Some(role);
        if let Some(index) = rule.roles.iter().position(|&id| role == id) {
            actor.formation = match rule.formations[index] {
                0 if pal3_510 => index as i32 + 1,
                0 if pal3a_509 || pal3a_510 => [1, 3, 5][index - 1],
                7 if move_id == 507 => index as i32 + 1,
                8 if move_id == 509 => [1, 2, 5][index - 1],
                formation => formation.into(),
            };
            actor.weapon_subtype = if pal3a && rule.weapons[index] == 0 {
                1
            } else {
                rule.weapons[index]
            };
            if index != 0 {
                match rule.conditions[index] {
                    selector @ (5 | 7 | 9) => {
                        let modifier = (selector - 5) as usize;
                        assert!(actor.stat_modifiers.set(modifier, true, false));
                    }
                    11 if move_id == 506 || pal3a_502 || pal3a_507 || (pal3a && is_508) => {
                        assert!(actor.stat_modifiers.set(6, true, false));
                    }
                    11 => actor.stat_modifiers.active[6] = true,
                    13 => assert!(actor.set_hold_condition(true)),
                    14 => actor.magic_sealed = true,
                    selector @ (20 | 21) => {
                        assert!(actor.set_barrier_condition(slot, (selector - 19) as usize, true));
                    }
                    23 => {
                        actor.vitals.current.hp = actor.vitals.maximum.hp / 10 - 1;
                        dying_partners.push(slot);
                    }
                    24 => {
                        actor.vitals.current.hp = 0;
                        ko_partners.push(slot);
                    }
                    26 => actor.poison.active[index] = true,
                    selector => panic!("unexpected combo {move_id} selector {selector}"),
                }
            }
        } else {
            assert!(heals_allies);
            actor.formation = 3;
        }
        if heals_allies {
            actor.vitals.current.hp /= 2;
        }
        actors[slot] = Some(actor);
    }
    actors[5] = Some(enemy5);
    actors[10] = Some(enemy10);
    let formation =
        std::array::from_fn(|slot| actors[slot].as_ref().map(|actor| actor.formation as u8));
    let mut magic = crate::openpal3::states::magic::MagicState::default();
    if rule.action != 0 {
        assert!(magic.learn(source as i32, rule.action, &data));
    }
    let money = if move_id == 501 && !pal3a_501 {
        20_000
    } else {
        0
    };
    let mut battle = BattleState::new(actors, Opening::PartyReady, 1, money)
        .with_combined_actions(&data)
        .with_party_magic(magic);
    battle.set_game(game);
    if pal3a_501 || pal3a_504 || pal3a_510 || (!pal3a && matches!(move_id, 502 | 507)) {
        let expected: &[usize] = match move_id {
            507 => &[1, 2, 4],
            510 => &[1, 3, 4],
            _ => &[2],
        };
        assert_eq!(dying_partners, expected);
        assert_eq!(
            battle.unsupported_action_redirect(source, rule.action),
            None
        );
    }
    if pal3_510 {
        assert_eq!(ko_partners, [2, 3, 4]);
        assert_eq!(
            battle.unsupported_action_redirect(source, rule.action),
            None
        );
    }
    let required_modifiers: &[(usize, usize)] = match move_id {
        502 if pal3a_502 => &[(1, 6)],
        503 if pal3a_503 => &[(2, 2)],
        504 if !pal3a => &[(1, 0), (2, 2)],
        506 if !pal3a => &[(0, 6), (2, 6)],
        507 if pal3a_507 => &[(0, 6), (3, 6)],
        508 if pal3a => &[(0, 6), (4, 6)],
        509 if pal3a_509 => &[(1, 0), (2, 0), (3, 0)],
        509 => &[(4, 0), (3, 2), (1, 4)],
        _ => &[],
    };
    if !required_modifiers.is_empty() {
        assert_eq!(
            battle.unsupported_action_redirect(source, rule.action),
            Some(move_id)
        );
        for &(slot, modifier) in required_modifiers {
            let partner = battle.actor(slot).unwrap().clone();
            assert!(partner.stat_modifiers.active[modifier]);
            let mut unbuffed = partner.clone();
            unbuffed.stat_modifiers.set(modifier, false, false);
            battle.set_actor_for_test(slot, Some(unbuffed));
            assert_eq!(
                battle.unsupported_action_redirect(source, rule.action),
                None,
                "{path}: missing required buff in slot {slot}"
            );
            battle.set_actor_for_test(slot, Some(partner));
        }
    }
    if pal3a_505 {
        assert_eq!(
            battle.unsupported_action_redirect(source, rule.action),
            Some(move_id)
        );
        let partner = battle.actor_mut_for_test(1).unwrap();
        assert!(partner.set_hold_condition(false));
        assert_eq!(
            battle.unsupported_action_redirect(source, rule.action),
            None
        );
        let partner = battle.actor_mut_for_test(1).unwrap();
        assert!(partner.set_hold_condition(true));
    } else if move_id == 505 {
        assert_eq!(
            battle.unsupported_action_redirect(source, rule.action),
            Some(move_id)
        );
        for (slot, barrier) in [(0, 1), (1, 2)] {
            let partner = battle.actor_mut_for_test(slot).unwrap();
            assert!(partner.set_barrier_condition(slot, barrier, false));
            assert_eq!(
                battle.unsupported_action_redirect(source, rule.action),
                None,
                "{path}: missing required barrier in slot {slot}"
            );
            let partner = battle.actor_mut_for_test(slot).unwrap();
            assert!(partner.set_barrier_condition(slot, barrier, true));
        }
    }
    if pal3a_506 {
        assert_eq!(
            battle.unsupported_action_redirect(source, rule.action),
            Some(move_id)
        );
        assert!(battle.set_poison(0, 1, false).unwrap());
        assert_eq!(
            battle.unsupported_action_redirect(source, rule.action),
            None
        );
        assert!(battle.set_poison(0, 4, true).unwrap());
    }
    let mut commands = BattleCommands::new(battle);
    commands.set_running(true);

    let config = ArenaConfig::load(&assets).unwrap();
    let selection = config.select("m01", "1", 0).unwrap();
    let mut arena = BattleArena::load(
        &assets,
        &config,
        selection,
        &formation,
        radiance::scene::Camera::new(),
    )
    .unwrap();
    for (slot, &role) in party.iter().enumerate().filter(|(_, role)| **role != 0) {
        arena
            .add_actor(
                slot,
                assets
                    .load_role(&role.to_string(), start_clip, format!("combo_{slot}"), true)
                    .unwrap(),
            )
            .unwrap();
    }
    for slot in [5, 10] {
        arena
            .add_actor(
                slot,
                assets
                    .load_role(&enemy_role.model, start_clip, format!("combo_{slot}"), true)
                    .unwrap(),
            )
            .unwrap();
    }
    let entry = EntryCamera::load(&assets).unwrap();
    let mut host = BattlePresentationHost::new(arena, commands, entry).unwrap();
    host.arena.scene.load();
    host.arena.scene.set_active(true);
    host.ui.enable_player_spells(assets.stats_data());
    host.enable_trial_casting(&assets).unwrap();
    let link = host.trial_casting.as_ref().unwrap().1.get(move_id).unwrap();
    assert_eq!(
        link.stages
            .iter()
            .filter(|stage| stage.effect_id >= 0)
            .map(|stage| stage.effect_id)
            .collect::<Vec<_>>(),
        [effect]
    );
    while !host.entry_finished() {
        let _ = host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
    }
    host.commands
        .battle_mut_for_test()
        .timeline_mut()
        .set_progress(source, super::super::timeline::READY_THRESHOLD, 0, false);
    let _ = host.advance(1. / 60.).unwrap();
    host.arena.scene.update(1. / 60.);

    let enemy5_rest = host.arena.rest_positions[5].unwrap();
    let enemy10_rest = host.arena.rest_positions[10].unwrap();
    let enemy_center = host.arena.center_enemy_position();
    assert!(
        (enemy5_rest.x - enemy_center.x).abs() > 1.0
            || (enemy5_rest.z - enemy_center.z).abs() > 1.0
    );
    assert!(host.arena.actor(10).unwrap().visible());
    if !dying_partners.is_empty() {
        let battle = host.commands.battle();
        for &slot in &dying_partners {
            let actor = battle.actor(slot).unwrap();
            assert_eq!(actor.native_condition(24), Some(true));
            assert!(actor.vitals.enabled);
            assert_eq!(actor.vitals.current.hp, actor.vitals.maximum.hp / 10 - 1);
        }
        assert_eq!(
            battle.unsupported_action_redirect(source, rule.action),
            Some(move_id)
        );
        if pal3a_510 {
            let battle = host.commands.battle_mut_for_test();
            for &slot in &dying_partners {
                battle
                    .actor_mut_for_test(slot)
                    .unwrap()
                    .seed_terminal_conditions(false, false);
                assert_eq!(
                    battle.unsupported_action_redirect(source, rule.action),
                    None,
                    "{path}: missing Dying condition in slot {slot}"
                );
                battle.normalize_resources();
            }
        }
    }

    if !ko_partners.is_empty() {
        let battle = host.commands.battle();
        for &slot in &ko_partners {
            let actor = battle.actor(slot).unwrap();
            assert_eq!(actor.native_condition(25), Some(true));
            assert!(!actor.vitals.enabled);
            assert!(!actor.vitals.removed);
            assert!(host.arena.actor(slot).is_some());
        }
        assert_eq!(
            battle.unsupported_action_redirect(source, rule.action),
            Some(move_id)
        );
    }

    let selected_enemy = if pal3a_503 || (!pal3a && move_id == 509) {
        10
    } else {
        5
    };
    let relocates_enemy = single_enemy && selected_enemy != 10;
    assert!(
        host.select_source(source),
        "{path}: {move_id} source selection"
    );
    let selected = match data.magic(rule.action) {
        None => {
            assert_eq!(rule.action, 0);
            host.select_attack_target(selected_enemy)
        }
        Some(def) => {
            // Confirm the caller's target, not the combined move's redirected target.
            let target = match def.target_mode {
                1 | 2 => source,
                3 | 4 => selected_enemy,
                mode => panic!("{path}: unexpected caller target mode {mode} for {move_id}"),
            };
            if def.kind == 0 {
                assert!(
                    host.ui.open_skill(&host.commands),
                    "{path}: {move_id} skill menu"
                );
                assert!(
                    host.ui.begin_skill(&host.commands, rule.action),
                    "{path}: {move_id} skill selection (prerequisite {}={})",
                    def.prerequisite,
                    def.prerequisite_value,
                );
                host.ui.choose_target(&host.commands, target)
            } else {
                host.select_spell_target(rule.action, target)
            }
        }
    };
    assert!(
        selected,
        "{path}: {move_id} caller {} target selection",
        rule.action
    );
    let resources = |host: &BattlePresentationHost, slot| {
        host.commands.battle().actor(slot).unwrap().vitals.current
    };
    let expected_targets: &[usize] = match rule.target_mode {
        1 => &[0, 3, 4],
        2 => std::slice::from_ref(&selected_enemy),
        3 => &[5, 10],
        mode => panic!("unexpected target mode {mode} for {move_id}"),
    };
    let snapshot = |host: &BattlePresentationHost| {
        std::array::from_fn::<_, ACTOR_SLOTS, _>(|slot| {
            host.commands.battle().actor(slot).map(|a| a.vitals.current)
        })
    };
    let before = snapshot(&host);
    let source_before = resources(&host, source);
    let mut saw_pose = [false; 5];
    let mut saw_group = false;
    let mut ui_submitted = false;
    #[cfg(not(vita))]
    let mut drew_before_impact = false;
    let mut impact_at = None;
    let mut settled = None;
    let mut saw_layout = false;
    #[cfg(not(vita))]
    let mut draws = QuadSink::default();
    for _ in 0..1800 {
        let step = host.advance(1. / 60.).unwrap();
        if let Some(result) = step.ui_command {
            assert!(!ui_submitted, "{path}: {move_id} dispatched twice");
            result
                .unwrap_or_else(|error| panic!("{path}: {move_id} UI command rejected: {error:?}"));
            ui_submitted = true;
        }
        assert!(
            host.melees[source].is_none(),
            "{path}: {move_id} ordinary attack started"
        );
        assert!(
            host.casts[source].is_none(),
            "{path}: {move_id} ordinary cast started"
        );
        for (slot, saw) in saw_pose
            .iter_mut()
            .enumerate()
            .filter(|(slot, _)| party[*slot] != 0)
        {
            let role =
                RoleController::get_role_controller(host.arena.actor(slot).unwrap()).unwrap();
            let expected_clip = match (pal3_510, slot) {
                (true, 2) => "z5081",
                (true, 3 | 4) => "z5111",
                _ => clip,
            };
            *saw |= role.inner::<RoleController>().active_animation_name() == expected_clip;
        }
        if let Some(layout) = &host.combined_layout {
            if let Some(impact) = &layout.impact {
                impact_at.get_or_insert_with(|| {
                    assert!((impact.at - host.time - delay).abs() < 0.001, "{path}");
                    assert_eq!(impact.plan.rule.id, move_id);
                    assert_eq!(impact.plan.targets.as_slice(), expected_targets);
                    assert!(ui_submitted, "{path}: {move_id} bypassed UI dispatch");
                    if is_508 {
                        let participants: &[usize] = if pal3a { &[1, 0, 4] } else { &[0, 1, 2, 3] };
                        assert_eq!(impact.plan.participants, participants, "{path}");
                    }
                    if pal3_510 {
                        assert_eq!(impact.plan.participants, [0, 4, 3, 2]);
                    }
                    if pal3a_507 {
                        assert_eq!(impact.plan.participants, [2, 0, 3], "{path}");
                    } else if pal3a_509 {
                        assert_eq!(impact.plan.participants, [0, 1, 2, 3], "{path}");
                    } else if pal3a_510 {
                        assert_eq!(impact.plan.participants, [0, 1, 3, 4], "{path}");
                    } else if pal3a && !is_508 {
                        let partner = match move_id {
                            502 | 505 => 1,
                            506 => 0,
                            _ => 2,
                        };
                        assert_eq!(impact.plan.participants, [source, partner], "{path}");
                    }
                    impact.at
                });
            }
            if let Some(pose) = &host.action_poses[source] {
                let effects = host.effects.as_ref().unwrap();
                saw_group |= effects.plans.contains_key(&effect)
                    && pose
                        .active_effects
                        .iter()
                        .any(|&group| effects.world.group_active(group).unwrap());
            }
            let pos5 = host.arena.actor(5).unwrap().transform().borrow().position();
            let expected = if relocates_enemy {
                enemy_center
            } else {
                enemy5_rest
            };
            let slot10 = host.arena.actor(10).unwrap();
            let pos10 = slot10.transform().borrow().position();
            let layout_matches = (pos5.x - expected.x).abs() < 1e-3
                && (pos5.z - expected.z).abs() < 1e-3
                && (relocates_enemy
                    || radiance::math::Vec3::sub(&pos10, &enemy10_rest).norm() < 1e-3)
                && slot10.visible() != relocates_enemy
                && host.commands.battle().timeline().paused();
            if !relocates_enemy && impact_at.is_some_and(|at| host.time < at) {
                assert!(layout_matches, "{path}: enemies moved before impact");
            }
            saw_layout |= layout_matches;
            #[cfg(not(vita))]
            if saw_group && !drew_before_impact && impact_at.is_some_and(|at| host.time < at) {
                drew_before_impact = host.submit_effect_quads(&mut draws).unwrap() > 0;
            }
        }
        if let Some(at) = impact_at {
            let current = snapshot(&host);
            if host.time < at {
                assert_eq!(current, before, "{path}: resources changed before impact");
            } else {
                let expected = settled.get_or_insert_with(|| {
                    for slot in 0..ACTOR_SLOTS {
                        if !expected_targets.contains(&slot) {
                            assert_eq!(current[slot], before[slot], "{path}: extra target hit");
                            continue;
                        }
                        let before = before[slot].unwrap();
                        let after = current[slot].unwrap();
                        if heals_allies {
                            assert!(after.hp > before.hp, "{path}: slot {slot} not healed");
                        } else if protected_target == Some(slot) {
                            assert_eq!(
                                after.hp, before.hp,
                                "{path}: barrier failed in slot {slot}"
                            );
                        } else {
                            assert!(after.hp < before.hp, "{path}: slot {slot} not damaged");
                        }
                        if pal3a {
                            assert!(
                                after.qi < before.qi && after.mp < before.mp,
                                "{path}: slot {slot} did not lose both Qi and MP"
                            );
                        } else if !single_enemy || pal3_510 || is_508 {
                            assert_eq!((after.qi, after.mp), (before.qi, before.mp));
                        }
                    }
                    current
                });
                assert_eq!(&current, expected, "{path}: impact settled more than once");
            }
        }
        host.arena.scene.update(1. / 60.);
        if settled.is_some() && !host.has_pending_presentations() {
            break;
        }
    }
    assert!(settled.is_some(), "{path}: timed impact");
    #[cfg(not(vita))]
    if pal3a_503 {
        let effects = host.effects.as_ref().unwrap();
        assert!(
            effects
                .particle_assets
                .contains_key("effect/gbparticle/boom000.par"),
            "{path}: missing the group 978 particle with a shared CSF dependency"
        );
    }
    assert!(saw_group, "{path}: linked effect group {effect}");
    #[cfg(not(vita))]
    assert!(
        drew_before_impact && !draws.batches.is_empty(),
        "{path}: no CPU quad submission from group {effect}"
    );
    for (slot, role) in party.into_iter().enumerate() {
        assert_eq!(
            saw_pose[slot],
            role != 0 && rule.roles.contains(&role),
            "{path}: unexpected animation coverage for combo {move_id} slot {slot}"
        );
    }
    assert!(
        saw_layout,
        "{path}: incorrect staged layout or unpaused timeline"
    );
    assert!(host.combined_layout.is_none());
    let restored_pos5 = host.arena.actor(5).unwrap().transform().borrow().position();
    assert!(
        (restored_pos5.x - enemy5_rest.x).abs() < 1e-3
            && (restored_pos5.z - enemy5_rest.z).abs() < 1e-3,
        "native 0x4ff740 must restore enemy slot 5 to its rest position after combo"
    );
    assert!(
        host.arena.actor(10).unwrap().visible(),
        "native 0x4ff740 must unhide slot 10 after combo"
    );
    assert!(!host.has_pending_presentations());
    assert!(host.blocked().is_none());
    for slot in ko_partners {
        let actor = host.commands.battle().actor(slot).unwrap();
        assert_eq!(actor.native_condition(25), Some(true));
        assert!(!actor.vitals.enabled);
    }
    let source_after = resources(&host, source);
    assert_eq!(
        (source_after.qi, source_after.mp),
        (source_before.qi, source_before.mp)
    );
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_pal3a_action_poses_play_native_skill_and_item_clips() {
    use super::super::arena::{ArenaConfig, BattleArena};
    use super::super::battle::{BattleState, PhysicalActor};
    use super::super::camera::EntryCamera;
    use super::super::commands::BattleCommands;
    use super::super::timeline::Opening;
    use crate::openpal3::states::inventory::InventoryState;

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    ));
    let data = assets.stats_data();
    let enemy_id = (1000u32..10000)
        .find(|&id| {
            data.combat_role(id).is_some_and(|role| {
                role.kind == 2 && !role.model.is_empty() && role.attributes[0] > 0
            })
        })
        .expect("authored PAL3A combat enemy must exist");
    let enemy_role = data.combat_role(enemy_id).unwrap();
    let enemy_attrs = crate::openpal3::states::stats::Attributes {
        hp: enemy_role.attributes[0].max(200),
        qi: 100,
        mp: 200,
        attack: enemy_role.attributes[3].max(10),
        defense: enemy_role.attributes[4].max(5),
        speed: enemy_role.attributes[5].max(10),
        luck: enemy_role.attributes[6].max(5),
        elements: [0; 5],
    };
    let mut enemy_actor = PhysicalActor::new(
        enemy_role.level.max(1),
        enemy_attrs,
        crate::openpal3::states::stats::Resources {
            hp: enemy_attrs.hp,
            qi: enemy_attrs.qi,
            mp: enemy_attrs.mp,
        },
    );
    enemy_actor.role_id = Some(enemy_id);
    enemy_actor.formation = 1;
    let party_attrs = crate::openpal3::states::stats::Attributes {
        hp: 5000,
        qi: 100,
        mp: 5000,
        attack: 120,
        defense: 60,
        speed: 30,
        luck: 20,
        elements: [0; 5],
    };
    let mut party0 = PhysicalActor::new(
        99,
        party_attrs,
        crate::openpal3::states::stats::Resources {
            hp: 5000,
            qi: 100,
            mp: 5000,
        },
    );
    party0.role_id = Some(101);
    party0.formation = 1;
    let mut party1 = party0.clone();
    party1.role_id = Some(102);
    party1.formation = 2;
    let mut party2 = party0.clone();
    party2.role_id = Some(103);
    party2.formation = 3;
    party2.weapon_subtype = 5;
    party2.hit_divisor = 2;
    let mut party3 = party0.clone();
    party3.role_id = Some(104);
    party3.formation = 4;
    let mut party4 = party0.clone();
    party4.role_id = Some(105);
    party4.formation = 5;
    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    actors[0] = Some(party0);
    actors[1] = Some(party1);
    actors[2] = Some(party2);
    actors[3] = Some(party3);
    actors[4] = Some(party4);
    actors[5] = Some(enemy_actor);
    let mut magic = crate::openpal3::states::magic::MagicState::default();
    magic.learn(0, 4105, &data);
    magic.learn(0, 4106, &data);
    let mut battle =
        BattleState::new(actors, Opening::PartyReady, 1, 10000).with_party_magic(magic);
    battle.set_game(crate::GameType::PAL3A);
    battle.set_combined_actions_for_test(crate::GameType::PAL3A, Vec::new());
    let mut commands = BattleCommands::new(battle);
    commands.set_running(true);

    let config = ArenaConfig::load(&assets).unwrap();
    let selection = config.select("q01", "q01", 0).unwrap();
    let mut formation = [None; ACTOR_SLOTS];
    formation[0] = Some(1);
    formation[1] = Some(2);
    formation[2] = Some(3);
    formation[3] = Some(4);
    formation[4] = Some(5);
    formation[5] = Some(1);
    let mut arena = BattleArena::load(
        &assets,
        &config,
        selection,
        &formation,
        radiance::scene::Camera::new(),
    )
    .unwrap();
    arena
        .add_actor(
            0,
            assets
                .load_role("101", "z03", "pal3a_party0".into(), true)
                .unwrap(),
        )
        .unwrap();
    arena
        .add_actor(
            1,
            assets
                .load_role("102", "z03", "pal3a_party1".into(), true)
                .unwrap(),
        )
        .unwrap();
    arena
        .add_actor(
            2,
            assets
                .load_role("103", "z03", "pal3a_party2".into(), true)
                .unwrap(),
        )
        .unwrap();
    arena
        .add_actor(
            3,
            assets
                .load_role("104", "z03", "pal3a_party3".into(), true)
                .unwrap(),
        )
        .unwrap();
    arena
        .add_actor(
            4,
            assets
                .load_role("105", "z03", "pal3a_party4".into(), true)
                .unwrap(),
        )
        .unwrap();
    arena
        .add_actor(
            5,
            assets
                .load_role(&enemy_role.model, "z03", "pal3a_enemy5".into(), true)
                .unwrap(),
        )
        .unwrap();
    let entry = EntryCamera::load(&assets).unwrap();
    let mut host = BattlePresentationHost::new(arena, commands, entry).unwrap();
    host.arena.scene.load();
    host.arena.scene.set_active(true);
    host.ui.enable_player_spells(assets.stats_data());
    host.enable_trial_casting(&assets).unwrap();
    while !host.entry_finished() {
        let _ = host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
    }

    let mut inventory = InventoryState::default();
    let item_id = 6201;
    let caster = host
        .commands
        .battle_mut_for_test()
        .actor_mut_for_test(0)
        .unwrap();
    caster.vitals.current.hp = caster.vitals.maximum.hp;
    inventory.add_stack(item_id, 5);
    inventory.add_stack(6206, 3);
    host.ui.set_inventory(inventory.clone());
    host.commands
        .battle_mut_for_test()
        .timeline_mut()
        .set_progress(0, super::super::timeline::READY_THRESHOLD, 0, false);
    let _ = host.advance(1. / 60.).unwrap();
    host.arena.scene.update(1. / 60.);
    let queued_item = host
        .commands
        .queue_player_item(0, item_id, SpellTargets::Single(0), &inventory, &data)
        .unwrap();
    host.queued[0] = Some(queued_item);
    let mut saw_item_clip = false;
    let mut hemostatic_herb_title_uses = 0;
    for _ in 0..600 {
        hemostatic_herb_title_uses += host.advance(1. / 60.).unwrap().hemostatic_herb_title_uses;
        let role = RoleController::get_role_controller(host.arena.actor(0).unwrap()).unwrap();
        let clip = role.inner::<RoleController>().active_animation_name();
        if clip == "z09" || clip == "z10" {
            saw_item_clip = true;
        }
        host.arena.scene.update(1. / 60.);
        if saw_item_clip && !host.has_pending_presentations() {
            break;
        }
    }
    assert!(saw_item_clip, "PAL3A item must play z09 or z10");
    assert_eq!(hemostatic_herb_title_uses, 1);
    assert!(!host.has_pending_presentations());

    // PAL3A skill 4106 -> z18 (fallback z17 if model lacks z18).
    {
        host.commands
            .battle_mut_for_test()
            .timeline_mut()
            .set_progress(0, super::super::timeline::READY_THRESHOLD, 0, false);
        let _ = host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
        let skill_def = data.magic(4106).expect("PAL3A skill 4106 must exist");
        let skill_targets = match skill_def.target_mode {
            1 => SpellTargets::Single(0),
            2 => {
                let mut mask = [false; ACTOR_SLOTS];
                mask[0] = true;
                SpellTargets::Group(mask)
            }
            3 => SpellTargets::Single(5),
            _ => {
                let mut mask = [false; ACTOR_SLOTS];
                mask[5] = true;
                SpellTargets::Group(mask)
            }
        };
        let queued = host
            .commands
            .queue_player_skill(0, 4106, skill_targets, Some(&inventory), &data)
            .unwrap();
        host.queued[0] = Some(queued);
        let mut saw_clip = false;
        let mut money_heal_title_targets = 0;
        for _ in 0..600 {
            money_heal_title_targets += host.advance(1. / 60.).unwrap().money_heal_title_targets;
            let role = RoleController::get_role_controller(host.arena.actor(0).unwrap()).unwrap();
            let clip = role.inner::<RoleController>().active_animation_name();
            if clip == "z18" || clip == "z17" {
                saw_clip = true;
            }
            host.arena.scene.update(1. / 60.);
            if saw_clip && !host.has_pending_presentations() {
                break;
            }
        }
        assert!(saw_clip, "PAL3A skill 4106 must play z18 (or fallback z17)");
        assert_eq!(money_heal_title_targets, 1);
        assert!(!host.has_pending_presentations());
    }

    let caster_entity = host.arena.actor(0).unwrap();
    let rest = caster_entity.transform().borrow().position();
    assert!(host.arena.actor_at_rest(0).unwrap());
    for (poisoned, barrier, hermit, moving, expected) in [
        (true, false, false, false, 1),
        (false, false, false, false, 1),
        (false, true, false, false, 0),
        (false, false, false, true, 0),
        (true, false, true, false, 1),
    ] {
        let battle = host.commands.battle_mut_for_test();
        let caster = battle.actor_mut_for_test(0).unwrap();
        caster.magic_barrier = barrier;
        if poisoned {
            for index in 0..5 {
                battle.set_poison(0, index, true).unwrap();
            }
        }
        battle
            .actor_mut_for_test(0)
            .unwrap()
            .set_invulnerable_condition(hermit);
        battle
            .timeline_mut()
            .set_progress(0, super::super::timeline::READY_THRESHOLD, 0, false);
        let mut position = rest;
        if moving {
            position.x += 30.;
        }
        caster_entity
            .transform()
            .borrow_mut()
            .set_position(&position);
        let queued = host
            .commands
            .queue_player_skill(0, 4105, SpellTargets::Single(0), Some(&inventory), &data)
            .unwrap();
        let mut step = PresentationHostStep::default();
        host.resolve_skill_impact(queued, 0, 0., &mut step).unwrap();
        assert_eq!(step.poison_cleanse_title_uses, expected);
    }

    let mut mask = [false; ACTOR_SLOTS];
    mask[0] = true;
    for (barrier, hermit, distance, expected) in [
        (false, false, 0., 1),
        (true, false, 0., 0),
        (false, false, 30., 0),
        (false, true, 0., 1),
    ] {
        let battle = host.commands.battle_mut_for_test();
        let caster = battle.actor_mut_for_test(0).unwrap();
        caster.set_invulnerable_condition(hermit);
        caster.magic_barrier = barrier;
        caster.vitals.current.hp = caster.vitals.maximum.hp;
        caster.vitals.current.qi = caster.vitals.maximum.qi;
        battle
            .timeline_mut()
            .set_progress(0, super::super::timeline::READY_THRESHOLD, 0, false);
        let mut position = rest;
        position.x += distance;
        caster_entity
            .transform()
            .borrow_mut()
            .set_position(&position);
        let queued = host
            .commands
            .queue_player_skill(0, 4106, SpellTargets::Group(mask), Some(&inventory), &data)
            .unwrap();
        let mut step = PresentationHostStep::default();
        host.resolve_skill_impact(queued, 0, 0., &mut step).unwrap();
        assert_eq!(
            step.money_heal_title_targets, expected,
            "Magic Barrier={barrier}, Hermit={hermit}, distance={distance}"
        );
    }

    let mut moving = rest;
    moving.x += 14.;
    caster_entity.transform().borrow_mut().set_position(&moving);
    assert!(!host.arena.actor_at_rest(0).unwrap());
    host.commands
        .battle_mut_for_test()
        .timeline_mut()
        .set_progress(0, super::super::timeline::READY_THRESHOLD, 0, false);
    let queued_item = host
        .commands
        .queue_player_item(0, item_id, SpellTargets::Single(0), &inventory, &data)
        .unwrap();
    let mut step = PresentationHostStep::default();
    host.resolve_item_ready(queued_item, 0, 0., &mut step)
        .unwrap();
    assert_eq!(step.hemostatic_herb_title_uses, 0);
    assert_eq!(step.consumed_items, [item_id]);

    for (distance, hermit, expected) in [(0., false, 1), (0., true, 1), (14., false, 0)] {
        let battle = host.commands.battle_mut_for_test();
        let caster = battle.actor_mut_for_test(0).unwrap();
        caster.set_invulnerable_condition(hermit);
        caster.vitals.current.mp = caster.vitals.maximum.mp - i32::from(hermit);
        let mp = caster.vitals.current.mp;
        battle
            .timeline_mut()
            .set_progress(0, super::super::timeline::READY_THRESHOLD, 0, false);
        let mut position = rest;
        position.x += distance;
        caster_entity
            .transform()
            .borrow_mut()
            .set_position(&position);
        let queued = host
            .commands
            .queue_player_item(0, 6206, SpellTargets::Single(0), &inventory, &data)
            .unwrap();
        let mut step = PresentationHostStep::default();
        host.resolve_item_ready(queued, 0, 0., &mut step).unwrap();
        assert_eq!(step.spirit_restoring_pill_title_uses, expected);
        assert_eq!(step.hemostatic_herb_title_uses, 0);
        assert_eq!(step.consumed_items, [6206]);
        assert_eq!(
            host.commands.battle().actor(0).unwrap().vitals.current.mp,
            mp
        );
    }

    // The direct item-resolution cases above leave an unpolled action pose.
    host.action_poses[0] = None;
    caster_entity.transform().borrow_mut().set_position(&rest);
    let target = host.arena.actor(5).unwrap();
    let target_rest = host.arena.rest_positions[5].unwrap();
    for source in [0, 1, 2, 3, 4] {
        let battle = host.commands.battle_mut_for_test();
        battle.actor_mut_for_test(source).unwrap().attributes.luck = 200;
        battle.timeline_mut().set_progress(
            source,
            super::super::timeline::READY_THRESHOLD,
            0,
            false,
        );
        host.queue_attack_command(source, 5).unwrap();
    }
    host.turns_allowed = false;
    let bow = RoleController::get_role_controller(host.arena.actor(2).unwrap()).unwrap();
    let bow = bow.inner::<RoleController>();
    let mut supplied_bow_markers = false;
    let mut resolved = [0; 5];
    let mut saw_bow_primary = false;
    for frame in 0..600 {
        if frame == 5 {
            target.transform().borrow_mut().set_position(&Vec3::new(
                target_rest.x,
                target_rest.y + 14.,
                target_rest.z,
            ));
        }
        let report = host.advance(1. / 60.).unwrap();
        let mut expected = Vec::new();
        for (source, step) in report.melees {
            if source == 2 && step.attack_markers == 1 && step.hits.is_empty() {
                saw_bow_primary = true;
            }
            for hit in step.hits {
                assert!(frame >= 5);
                assert_eq!(hit.outcome, super::super::battle::AttackOutcome::Miss);
                assert!(hit.critical);
                match source {
                    0 => expected.push(AttackTitleEvent::NangongHuangCritical),
                    1 => expected.push(AttackTitleEvent::WenHuiCritical),
                    2 => expected.push(AttackTitleEvent::WangPengxuCritical),
                    3 => expected.push(AttackTitleEvent::XingXuanCritical),
                    4 => expected.push(AttackTitleEvent::LeiYuangeCritical),
                    _ => {}
                }
                expected.push(AttackTitleEvent::Normal(match source {
                    0 => NormalAttackTitleSource::NangongHuang,
                    1 => NormalAttackTitleSource::WenHui,
                    2 => NormalAttackTitleSource::WangPengxu,
                    3 => NormalAttackTitleSource::XingXuan,
                    4 => NormalAttackTitleSource::LeiYuange,
                    _ => panic!("unexpected attack source {source}"),
                }));
                resolved[source] += 1;
            }
        }
        assert_eq!(report.attack_title_events, expected);
        if !supplied_bow_markers && bow.active_animation_name() == "z01" {
            use radiance::components::mesh::event::AnimationEvent;

            // Exercise both callback branches on the shipped model with controlled timing.
            bow.active_animation()
                .inner::<AnimatedMeshComponent>()
                .set_animation_events(vec![
                    AnimationEvent::new("work".into(), 0.15),
                    AnimationEvent::new("work1".into(), 0.25),
                ]);
            supplied_bow_markers = true;
        }
        if resolved.iter().all(|&count| count > 0) {
            break;
        }
        host.arena.scene.update(1. / 60.);
    }
    assert!(resolved.iter().all(|&count| count > 0), "{resolved:?}");
    assert!(
        saw_bow_primary,
        "missing bow marker without a physical packet"
    );
    assert_eq!(resolved[2], 2, "the bow should dispatch two packets");

    assert!(host.blocked().is_none());
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_trial_enemy_spell_absorbs_into_money_shield_and_publishes_money_feedback() {
    let Ok(path) = std::env::var("PAL3_ASSET_PATH") else {
        return;
    };
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(path, None)),
        crate::GameType::PAL3,
    ));
    let data = assets.stats_data();
    let (enemy_role_id, spell_id) = (1..=2000u32)
        .find_map(|role_id| {
            let role = data.combat_role(role_id)?;
            let spell_id = role.spells.into_iter().find(|&id| {
                id != 0
                    && data.magic(id).is_some_and(|m| {
                        m.kind == 2 && matches!(m.target_mode, 3 | 4) && m.resource_amounts[0] < 0
                    })
            })?;
            Some((role_id, spell_id))
        })
        .expect("shipped PAL3 data must have an enemy role with an HP-damaging spell");
    let mut host = Box::new(live_admission_host(assets.clone(), 5, 0));
    let actors = std::array::from_fn(|slot| {
        host.commands
            .battle()
            .actor(slot)
            .cloned()
            .map(|mut actor| {
                actor.attributes.mp = 10000;
                actor.vitals.maximum.mp = 10000;
                actor.vitals.current.mp = 10000;
                if slot == 0 {
                    actor.vitals.money_shield = true;
                }
                if slot == 5 {
                    actor.role_id = Some(enemy_role_id);
                }
                actor
            })
    });
    host.commands = BattleCommands::new(BattleState::new(actors, Opening::EnemiesReady, 1, 5000));
    host.commands.set_running(true);
    host.enable_trial_casting(&assets).unwrap();
    let initial_hp = host.commands.battle().actor(0).unwrap().vitals.current.hp;
    let initial_money = host.commands.battle().money();
    let enemy_role = data.combat_role(enemy_role_id).unwrap();
    let profile = EnemyAiProfile::from_role(enemy_role);
    let spell = data.magic(spell_id).unwrap();
    let targets = if spell.target_mode == 4 {
        SpellTargets::Group([
            true, false, false, false, false, false, false, false, false, false, false,
        ])
    } else {
        SpellTargets::Single(0)
    };
    let id = host
        .commands
        .queue_enemy_spell(5, &profile, spell_id, targets, &data)
        .unwrap();
    host.queued[5] = Some(id);
    let mut saw_money_feedback = false;
    let mut seen_texts = Vec::new();
    let mut saw_cast_finish = false;
    for _ in 0..1200 {
        host.arena.scene.update(1. / 60.);
        let step = host.advance(1. / 60.).unwrap();
        if step.casts.iter().any(|(slot, c)| *slot == 5 && c.finished) {
            saw_cast_finish = true;
        }
        for draw in &host.feedback_draws {
            if draw.slot == 0 {
                if !seen_texts.contains(&draw.text) {
                    seen_texts.push(draw.text.clone());
                }
                if draw.color == 0x32ffff && draw.text.starts_with('-') {
                    saw_money_feedback = true;
                }
            }
        }
        if saw_money_feedback {
            break;
        }
    }
    assert!(
        saw_money_feedback,
        "money_shield must emit negative money floating feedback (spell={spell_id}, cast_finished={saw_cast_finish}, mp5={}, hp={}->{}, money={}->{}, seen={seen_texts:?}, blocked={:?})",
        host.commands.battle().actor(5).unwrap().vitals.current.mp,
        initial_hp,
        host.commands.battle().actor(0).unwrap().vitals.current.hp,
        initial_money,
        host.commands.battle().money(),
        host.blocked()
    );
    assert_eq!(
        host.commands.battle().actor(0).unwrap().vitals.current.hp,
        initial_hp
    );
    assert!(host.commands.battle().money() < initial_money);
    assert!(host.blocked().is_none());
    host.arena.scene.unload();
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_battle_presentation_host_submits_live_effect_quads_to_rendering_engine() {
    use radiance::rendering::{ClipSpaceQuadDraw, RenderingEngine};

    #[derive(Default)]
    struct QuadSink {
        batches: Vec<Vec<ClipSpaceQuadDraw>>,
    }

    impl RenderingEngine for QuadSink {
        fn submit_quads(
            &mut self,
            draws: Vec<ClipSpaceQuadDraw>,
        ) -> Result<(), Vec<ClipSpaceQuadDraw>> {
            self.batches.push(draws);
            Ok(())
        }
        fn begin_frame(&mut self) {}
        fn end_frame(&mut self) {}
        fn render(
            &mut self,
            _: Option<crosscom::ComRc<radiance::comdef::IScene>>,
            _: radiance::scene::Viewport,
            _: radiance::imgui::ImguiFrame,
        ) {
        }
        fn render_scene_to_target(
            &mut self,
            _: crosscom::ComRc<radiance::comdef::IScene>,
            _: &mut dyn radiance::rendering::RenderTarget,
        ) {
        }
        fn view_extent(&self) -> (u32, u32) {
            (800, 600)
        }
        fn component_factory(&self) -> Rc<dyn radiance::rendering::ComponentFactory> {
            Rc::new(UnusedFactory)
        }
        fn capture_last_frame(&mut self) -> Option<radiance::rendering::CapturedFrame> {
            None
        }
    }

    let Ok(path) = std::env::var("PAL3_ASSET_PATH") else {
        return;
    };
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(path, None)),
        crate::GameType::PAL3,
    ));
    let catalog = assets.combat_effect_catalog();
    let quad_effect_id = (1..=2000i32)
        .find(|&id| {
            EffectPlan::prepare(&catalog, id)
                .is_ok_and(|plan| !plan.quad_texture_names().is_empty())
        })
        .expect("shipped PAL3 catalog must contain a prepared Quad effect");

    let mut host = casting_host(assets.clone(), 0);
    let group = host
        .effects
        .as_mut()
        .unwrap()
        .spawn_effect_at(quad_effect_id, [0., 0., 0.])
        .unwrap()
        .expect("quad effect must spawn with preloaded texture");
    let mut sink = QuadSink::default();
    let mut submitted_draws = 0usize;
    for _ in 0..180 {
        host.arena.scene.update(1. / 60.);
        let _ = host.advance(1. / 60.).unwrap();
        submitted_draws += host.submit_effect_quads(&mut sink).unwrap();
        if submitted_draws > 0 {
            break;
        }
    }
    assert!(
        submitted_draws > 0 && !sink.batches.is_empty(),
        "live BattlePresentationHost must submit ClipSpaceQuadDraw batches for shipped Quad effect {quad_effect_id} (group={group})"
    );
    host.arena.scene.unload();
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_battle_presentation_host_submits_live_effect_particles_to_rendering_engine() {
    use radiance::rendering::{ClipSpaceQuadDraw, RenderingEngine};

    #[derive(Default)]
    struct ParticleSink {
        batches: Vec<Vec<ClipSpaceQuadDraw>>,
    }

    impl RenderingEngine for ParticleSink {
        fn submit_quads(
            &mut self,
            draws: Vec<ClipSpaceQuadDraw>,
        ) -> Result<(), Vec<ClipSpaceQuadDraw>> {
            self.batches.push(draws);
            Ok(())
        }
        fn begin_frame(&mut self) {}
        fn end_frame(&mut self) {}
        fn render(
            &mut self,
            _: Option<crosscom::ComRc<radiance::comdef::IScene>>,
            _: radiance::scene::Viewport,
            _: radiance::imgui::ImguiFrame,
        ) {
        }
        fn render_scene_to_target(
            &mut self,
            _: crosscom::ComRc<radiance::comdef::IScene>,
            _: &mut dyn radiance::rendering::RenderTarget,
        ) {
        }
        fn view_extent(&self) -> (u32, u32) {
            (800, 600)
        }
        fn component_factory(&self) -> Rc<dyn radiance::rendering::ComponentFactory> {
            Rc::new(UnusedFactory)
        }
        fn capture_last_frame(&mut self) -> Option<radiance::rendering::CapturedFrame> {
            None
        }
    }

    let Ok(path) = std::env::var("PAL3_ASSET_PATH") else {
        return;
    };
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(path, None)),
        crate::GameType::PAL3,
    ));
    let catalog = assets.combat_effect_catalog();
    let particle_effect_id = (1..=2000i32)
        .find(|&id| {
            EffectPlan::prepare(&catalog, id)
                .is_ok_and(|plan| !plan.particle_resource_names().is_empty())
        })
        .expect("shipped PAL3 catalog must contain a prepared Particle effect");

    let mut host = casting_host(assets.clone(), 0);
    let group = host
        .effects
        .as_mut()
        .unwrap()
        .spawn_effect_at(particle_effect_id, [0., 0., 0.])
        .unwrap()
        .expect("particle effect must spawn with preloaded .par and textures");
    let mut sink = ParticleSink::default();
    let mut particle_draws = 0usize;
    for _ in 0..300 {
        host.arena.scene.update(1. / 60.);
        let _ = host.advance(1. / 60.).unwrap();
        let _ = host.submit_effect_quads(&mut sink).unwrap();
        particle_draws += sink
            .batches
            .last()
            .into_iter()
            .flatten()
            .filter(|draw| {
                draw.material().shader() == &crate::openpal3::presentation::PAL3_PARTICLE_PROGRAM
            })
            .count();
        if particle_draws > 0 {
            break;
        }
    }
    assert!(
        particle_draws > 0,
        "live BattlePresentationHost must submit Pal3Particle GPU draws for shipped Particle effect {particle_effect_id} (group={group})"
    );
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_battle_presentation_host_submits_live_effect_cylinders_to_rendering_engine() {
    use fileformats::pal3::effect::EffectKind;
    use radiance::rendering::{ClipSpaceQuadDraw, RenderingEngine};

    #[derive(Default)]
    struct CylinderSink {
        batches: Vec<Vec<ClipSpaceQuadDraw>>,
    }

    impl RenderingEngine for CylinderSink {
        fn submit_quads(
            &mut self,
            draws: Vec<ClipSpaceQuadDraw>,
        ) -> Result<(), Vec<ClipSpaceQuadDraw>> {
            self.batches.push(draws);
            Ok(())
        }
        fn begin_frame(&mut self) {}
        fn end_frame(&mut self) {}
        fn render(
            &mut self,
            _: Option<crosscom::ComRc<radiance::comdef::IScene>>,
            _: radiance::scene::Viewport,
            _: radiance::imgui::ImguiFrame,
        ) {
        }
        fn render_scene_to_target(
            &mut self,
            _: crosscom::ComRc<radiance::comdef::IScene>,
            _: &mut dyn radiance::rendering::RenderTarget,
        ) {
        }
        fn view_extent(&self) -> (u32, u32) {
            (800, 600)
        }
        fn component_factory(&self) -> Rc<dyn radiance::rendering::ComponentFactory> {
            Rc::new(UnusedFactory)
        }
        fn capture_last_frame(&mut self) -> Option<radiance::rendering::CapturedFrame> {
            None
        }
    }

    let Ok(path) = std::env::var("PAL3_ASSET_PATH") else {
        return;
    };
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(path, None)),
        crate::GameType::PAL3,
    ));
    let catalog = assets.combat_effect_catalog();
    let cylinder_effect_id = (1..=2000i32)
        .find(|&id| {
            let has_cylinder = catalog.effect(id).is_some_and(|effect| {
                effect.objects.iter().any(|object| {
                    catalog
                        .template(object.template_id)
                        .is_some_and(|template| template.kind == EffectKind::Cylinder)
                })
            });
            has_cylinder && EffectPlan::prepare(&catalog, id).is_ok()
        })
        .expect("shipped PAL3 catalog must contain a prepared Cylinder effect");

    let mut host = casting_host(assets.clone(), 0);
    let group = host
        .effects
        .as_mut()
        .unwrap()
        .spawn_effect_at(cylinder_effect_id, [0., 0., 0.])
        .unwrap()
        .expect("cylinder effect must spawn with preloaded textures");
    let mut sink = CylinderSink::default();
    let mut cylinder_draws = 0usize;
    for _ in 0..300 {
        host.arena.scene.update(1. / 60.);
        let _ = host.advance(1. / 60.).unwrap();
        let _ = host.submit_effect_quads(&mut sink).unwrap();
        cylinder_draws += sink
            .batches
            .last()
            .into_iter()
            .flatten()
            .filter(|draw| {
                draw.material().shader() == &crate::openpal3::presentation::PAL3_QUAD_PROGRAM
            })
            .count();
        if cylinder_draws > 0 {
            break;
        }
    }
    assert!(
        cylinder_draws > 0,
        "live BattlePresentationHost must submit Pal3Quad GPU draws for shipped Cylinder effect {cylinder_effect_id} (group={group})"
    );
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_battle_presentation_host_submits_live_effect_shocks_to_rendering_engine() {
    use fileformats::pal3::effect::EffectKind;
    use radiance::rendering::{ClipSpaceQuadDraw, RenderingEngine};

    #[derive(Default)]
    struct ShockSink {
        batches: Vec<Vec<ClipSpaceQuadDraw>>,
    }

    impl RenderingEngine for ShockSink {
        fn submit_quads(
            &mut self,
            draws: Vec<ClipSpaceQuadDraw>,
        ) -> Result<(), Vec<ClipSpaceQuadDraw>> {
            self.batches.push(draws);
            Ok(())
        }
        fn begin_frame(&mut self) {}
        fn end_frame(&mut self) {}
        fn render(
            &mut self,
            _: Option<crosscom::ComRc<radiance::comdef::IScene>>,
            _: radiance::scene::Viewport,
            _: radiance::imgui::ImguiFrame,
        ) {
        }
        fn render_scene_to_target(
            &mut self,
            _: crosscom::ComRc<radiance::comdef::IScene>,
            _: &mut dyn radiance::rendering::RenderTarget,
        ) {
        }
        fn view_extent(&self) -> (u32, u32) {
            (800, 600)
        }
        fn component_factory(&self) -> Rc<dyn radiance::rendering::ComponentFactory> {
            Rc::new(UnusedFactory)
        }
        fn capture_last_frame(&mut self) -> Option<radiance::rendering::CapturedFrame> {
            None
        }
    }

    let Ok(path) = std::env::var("PAL3_ASSET_PATH") else {
        return;
    };
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(path, None)),
        crate::GameType::PAL3,
    ));
    let catalog = assets.combat_effect_catalog();
    let shock_effect_id = (1..=2000i32)
        .find(|&id| {
            let has_shock = catalog.effect(id).is_some_and(|effect| {
                effect.objects.iter().any(|object| {
                    catalog
                        .template(object.template_id)
                        .is_some_and(|template| template.kind == EffectKind::Shock)
                })
            });
            has_shock && EffectPlan::prepare(&catalog, id).is_ok()
        })
        .expect("shipped PAL3 catalog must contain a prepared Shock effect");

    let mut host = casting_host(assets.clone(), 0);
    let group = host
        .effects
        .as_mut()
        .unwrap()
        .spawn_effect_at(shock_effect_id, [0., 0., 0.])
        .unwrap()
        .expect("shock effect must spawn with preloaded textures");
    let mut sink = ShockSink::default();
    let mut shock_draws = 0usize;
    for _ in 0..300 {
        host.arena.scene.update(1. / 60.);
        let _ = host.advance(1. / 60.).unwrap();
        let _ = host.submit_effect_quads(&mut sink).unwrap();
        shock_draws += sink
            .batches
            .last()
            .into_iter()
            .flatten()
            .filter(|draw| {
                draw.material().shader() == &crate::openpal3::presentation::PAL3_QUAD_PROGRAM
            })
            .count();
        if shock_draws > 0 {
            break;
        }
    }
    assert!(
        shock_draws > 0,
        "live BattlePresentationHost must submit Pal3Quad GPU draws for shipped Shock effect {shock_effect_id} (group={group})"
    );
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_battle_presentation_host_applies_live_effect_quake_to_camera() {
    use fileformats::pal3::effect::EffectKind;

    let Ok(path) = std::env::var("PAL3_ASSET_PATH") else {
        return;
    };
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(path, None)),
        crate::GameType::PAL3,
    ));
    let catalog = assets.combat_effect_catalog();
    let quake_effect_id = (1..=2000i32)
        .find(|&id| {
            let has_quake = catalog.effect(id).is_some_and(|effect| {
                effect.objects.iter().any(|object| {
                    catalog
                        .template(object.template_id)
                        .is_some_and(|template| template.kind == EffectKind::Quake)
                })
            });
            has_quake && EffectPlan::prepare(&catalog, id).is_ok()
        })
        .expect("shipped PAL3 catalog must contain a prepared Quake effect");

    let mut host = casting_host(assets.clone(), 0);
    let base_y = host.arena.scene.camera().transform().matrix()[1][3];
    let group = host
        .effects
        .as_mut()
        .unwrap()
        .spawn_effect_at(quake_effect_id, [0., 0., 0.])
        .unwrap()
        .expect("quake effect must spawn");
    let mut max_y_delta = 0.0f32;
    for _ in 0..300 {
        host.arena.scene.update(1. / 60.);
        let _ = host.advance(1. / 60.).unwrap();
        let cur_y = host.arena.scene.camera().transform().matrix()[1][3];
        max_y_delta = max_y_delta.max((cur_y - base_y).abs());
    }
    assert!(
        max_y_delta > 0.01,
        "live BattlePresentationHost must shake camera eye Y for shipped Quake effect {quake_effect_id} (group={group}, max_y_delta={max_y_delta})"
    );
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_battle_presentation_host_submits_live_effect_explosives_to_rendering_engine() {
    use fileformats::pal3::effect::EffectKind;
    use radiance::rendering::{ClipSpaceQuadDraw, RenderingEngine};

    #[derive(Default)]
    struct ExplosiveSink {
        batches: Vec<Vec<ClipSpaceQuadDraw>>,
    }

    impl RenderingEngine for ExplosiveSink {
        fn submit_quads(
            &mut self,
            draws: Vec<ClipSpaceQuadDraw>,
        ) -> Result<(), Vec<ClipSpaceQuadDraw>> {
            self.batches.push(draws);
            Ok(())
        }
        fn begin_frame(&mut self) {}
        fn end_frame(&mut self) {}
        fn render(
            &mut self,
            _: Option<crosscom::ComRc<radiance::comdef::IScene>>,
            _: radiance::scene::Viewport,
            _: radiance::imgui::ImguiFrame,
        ) {
        }
        fn render_scene_to_target(
            &mut self,
            _: crosscom::ComRc<radiance::comdef::IScene>,
            _: &mut dyn radiance::rendering::RenderTarget,
        ) {
        }
        fn view_extent(&self) -> (u32, u32) {
            (800, 600)
        }
        fn component_factory(&self) -> Rc<dyn radiance::rendering::ComponentFactory> {
            Rc::new(UnusedFactory)
        }
        fn capture_last_frame(&mut self) -> Option<radiance::rendering::CapturedFrame> {
            None
        }
    }

    let Ok(path) = std::env::var("PAL3_ASSET_PATH") else {
        return;
    };
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(path, None)),
        crate::GameType::PAL3,
    ));
    let catalog = assets.combat_effect_catalog();
    let explosive_effect_id = (1..=2000i32)
        .find(|&id| {
            let has_explosive = catalog.effect(id).is_some_and(|effect| {
                effect.objects.iter().any(|object| {
                    catalog
                        .template(object.template_id)
                        .is_some_and(|template| template.kind == EffectKind::Explosive)
                })
            });
            has_explosive && EffectPlan::prepare(&catalog, id).is_ok()
        })
        .expect("shipped PAL3 catalog must contain a prepared Explosive effect");

    let mut host = casting_host(assets.clone(), 0);
    let group = host
        .effects
        .as_mut()
        .unwrap()
        .spawn_effect_at(explosive_effect_id, [0., 0., 0.])
        .unwrap()
        .expect("explosive effect must spawn with preloaded textures");
    let mut sink = ExplosiveSink::default();
    let mut explosive_draws = 0usize;
    for _ in 0..300 {
        host.arena.scene.update(1. / 60.);
        let _ = host.advance(1. / 60.).unwrap();
        let _ = host.submit_effect_quads(&mut sink).unwrap();
        explosive_draws += sink
            .batches
            .last()
            .into_iter()
            .flatten()
            .filter(|draw| {
                draw.material().shader() == &crate::openpal3::presentation::PAL3_QUAD_PROGRAM
            })
            .count();
        if explosive_draws > 0 {
            break;
        }
    }
    assert!(
        explosive_draws > 0,
        "live BattlePresentationHost must submit Pal3Quad GPU draws for shipped Explosive effect {explosive_effect_id} (group={group})"
    );
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_battle_presentation_host_submits_live_effect_meteors_to_rendering_engine() {
    use fileformats::pal3::effect::EffectKind;
    use radiance::rendering::{ClipSpaceQuadDraw, RenderingEngine};

    #[derive(Default)]
    struct MeteorSink {
        batches: Vec<Vec<ClipSpaceQuadDraw>>,
    }

    impl RenderingEngine for MeteorSink {
        fn submit_quads(
            &mut self,
            draws: Vec<ClipSpaceQuadDraw>,
        ) -> Result<(), Vec<ClipSpaceQuadDraw>> {
            self.batches.push(draws);
            Ok(())
        }
        fn begin_frame(&mut self) {}
        fn end_frame(&mut self) {}
        fn render(
            &mut self,
            _: Option<crosscom::ComRc<radiance::comdef::IScene>>,
            _: radiance::scene::Viewport,
            _: radiance::imgui::ImguiFrame,
        ) {
        }
        fn render_scene_to_target(
            &mut self,
            _: crosscom::ComRc<radiance::comdef::IScene>,
            _: &mut dyn radiance::rendering::RenderTarget,
        ) {
        }
        fn view_extent(&self) -> (u32, u32) {
            (800, 600)
        }
        fn component_factory(&self) -> Rc<dyn radiance::rendering::ComponentFactory> {
            Rc::new(UnusedFactory)
        }
        fn capture_last_frame(&mut self) -> Option<radiance::rendering::CapturedFrame> {
            None
        }
    }

    let Ok(path) = std::env::var("PAL3_ASSET_PATH") else {
        return;
    };
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(path, None)),
        crate::GameType::PAL3,
    ));
    let catalog = assets.combat_effect_catalog();
    let meteor_effect_id = (1..=2000i32)
        .find(|&id| {
            let has_meteor = catalog.effect(id).is_some_and(|effect| {
                effect.objects.iter().any(|object| {
                    catalog
                        .template(object.template_id)
                        .is_some_and(|template| template.kind == EffectKind::Meteor)
                })
            });
            has_meteor && EffectPlan::prepare(&catalog, id).is_ok()
        })
        .expect("shipped PAL3 catalog must contain a prepared Meteor effect");

    let mut host = casting_host(assets.clone(), 0);
    let group = host
        .effects
        .as_mut()
        .unwrap()
        .spawn_effect_at(meteor_effect_id, [0., 0., 0.])
        .unwrap()
        .expect("meteor effect must spawn with preloaded textures");
    let mut sink = MeteorSink::default();
    let mut meteor_draws = 0usize;
    for _ in 0..300 {
        host.arena.scene.update(1. / 60.);
        let _ = host.advance(1. / 60.).unwrap();
        let _ = host.submit_effect_quads(&mut sink).unwrap();
        meteor_draws += sink
            .batches
            .last()
            .into_iter()
            .flatten()
            .filter(|draw| {
                draw.material().shader() == &crate::openpal3::presentation::PAL3_QUAD_PROGRAM
            })
            .count();
        if meteor_draws > 0 {
            break;
        }
    }
    assert!(
        meteor_draws > 0,
        "live BattlePresentationHost must submit Pal3Quad GPU draws for shipped Meteor effect {meteor_effect_id} (group={group})"
    );
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_battle_presentation_host_applies_live_effect_time_scale() {
    use fileformats::pal3::effect::EffectKind;

    let Ok(path) = std::env::var("PAL3_ASSET_PATH") else {
        return;
    };
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(path, None)),
        crate::GameType::PAL3,
    ));
    let catalog = assets.combat_effect_catalog();
    let (effect_id, time_template, time_object) = (1..=2000i32)
        .find_map(|id| {
            let effect = catalog.effect(id)?;
            let object = effect.objects.iter().find(|object| {
                catalog
                    .template(object.template_id)
                    .is_some_and(|template| template.kind == EffectKind::Time)
            })?;
            let template = catalog.template(object.template_id)?.clone();
            Some((id, template, object.clone()))
        })
        .expect("shipped PAL3 catalog must contain a Time effect");

    let mut playback = super::super::time_playback::TimePlayback::new(&time_template, 0.0).unwrap();
    for track in &time_object.tracks {
        playback.schedule(track).unwrap();
    }
    let mut scale = 1.0f32;
    let mut observed_non_unit_scale = false;
    let mut now = 0.0f32;
    for _ in 0..600 {
        now += 1.0 / 60.0;
        playback.advance_to(now, &mut scale).unwrap();
        if (scale - 1.0).abs() > 1e-4 {
            observed_non_unit_scale = true;
        }
        if playback.finished() {
            break;
        }
    }
    assert!(
        observed_non_unit_scale,
        "TimePlayback must modulate time_scale for shipped PAL3 Time effect {effect_id}"
    );
}

#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_battle_presentation_host_submits_live_effect_grids_to_rendering_engine() {
    use fileformats::pal3::effect::EffectKind;
    use radiance::rendering::{ClipSpaceQuadDraw, RenderingEngine};

    #[derive(Default)]
    struct GridSink {
        batches: Vec<Vec<ClipSpaceQuadDraw>>,
    }
    impl RenderingEngine for GridSink {
        fn submit_quads(
            &mut self,
            draws: Vec<ClipSpaceQuadDraw>,
        ) -> Result<(), Vec<ClipSpaceQuadDraw>> {
            self.batches.push(draws);
            Ok(())
        }
        fn begin_frame(&mut self) {}
        fn end_frame(&mut self) {}
        fn render(
            &mut self,
            _: Option<crosscom::ComRc<radiance::comdef::IScene>>,
            _: radiance::scene::Viewport,
            _: radiance::imgui::ImguiFrame,
        ) {
        }
        fn render_scene_to_target(
            &mut self,
            _: crosscom::ComRc<radiance::comdef::IScene>,
            _: &mut dyn radiance::rendering::RenderTarget,
        ) {
        }
        fn view_extent(&self) -> (u32, u32) {
            (800, 600)
        }
        fn component_factory(&self) -> Rc<dyn radiance::rendering::ComponentFactory> {
            Rc::new(UnusedFactory)
        }
        fn capture_last_frame(&mut self) -> Option<radiance::rendering::CapturedFrame> {
            None
        }
    }

    let Ok(path) = std::env::var("PAL3_ASSET_PATH") else {
        return;
    };
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(path, None)),
        crate::GameType::PAL3,
    ));
    let catalog = assets.combat_effect_catalog();
    let grid_effect_id = (1..=2000i32)
        .find(|&id| {
            let has_grid = catalog.effect(id).is_some_and(|effect| {
                effect.objects.iter().any(|object| {
                    catalog
                        .template(object.template_id)
                        .is_some_and(|template| template.kind == EffectKind::Grid)
                })
            });
            has_grid && EffectPlan::prepare(&catalog, id).is_ok()
        })
        .expect("shipped PAL3 catalog must contain a prepared Grid effect");

    let mut host = casting_host(assets.clone(), 0);
    let group = host
        .effects
        .as_mut()
        .unwrap()
        .spawn_effect_at(grid_effect_id, [0., 0., 0.])
        .unwrap()
        .expect("grid effect must spawn with preloaded textures");
    let mut sink = GridSink::default();
    let mut grid_draws = 0usize;
    for _ in 0..300 {
        host.arena.scene.update(1. / 60.);
        let _ = host.advance(1. / 60.).unwrap();
        let _ = host.submit_effect_quads(&mut sink).unwrap();
        grid_draws += sink
            .batches
            .last()
            .into_iter()
            .flatten()
            .filter(|draw| {
                draw.material().shader() == &crate::openpal3::presentation::PAL3_QUAD_PROGRAM
            })
            .count();
        if grid_draws > 0 {
            break;
        }
    }
    assert!(
        grid_draws > 0,
        "live BattlePresentationHost must submit Pal3Quad GPU draws for shipped Grid effect {grid_effect_id} (group={group})"
    );
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_battle_presentation_host_mounts_live_effect_models_in_scene() {
    use fileformats::pal3::effect::EffectKind;
    let Ok(path) = std::env::var("PAL3_ASSET_PATH") else {
        return;
    };
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(path, None)),
        crate::GameType::PAL3,
    ));
    let catalog = assets.combat_effect_catalog();
    let model_effect_id = (1..=2000i32)
        .find(|&id| {
            let has_model = catalog.effect(id).is_some_and(|effect| {
                effect.objects.iter().any(|object| {
                    catalog
                        .template(object.template_id)
                        .is_some_and(|template| template.kind == EffectKind::Model)
                })
            });
            has_model && EffectPlan::prepare(&catalog, id).is_ok()
        })
        .expect("shipped PAL3 catalog must contain a prepared Model effect");

    let mut host = casting_host(assets.clone(), 0);
    let group = host
        .effects
        .as_mut()
        .unwrap()
        .spawn_effect_at(model_effect_id, [0., 0., 0.])
        .unwrap()
        .expect("model effect must spawn");
    let mut saw_mounted = false;
    for _ in 0..600 {
        host.arena.scene.update(1. / 60.);
        let _ = host.advance(1. / 60.).unwrap();
        if host.active_effect_model_count() > 0 {
            saw_mounted = true;
        }
        if saw_mounted && !host.effect_world().unwrap().group_active(group).unwrap() {
            break;
        }
    }
    assert!(
        saw_mounted,
        "live BattlePresentationHost must mount .cvd entity in scene for shipped Model effect {model_effect_id} (group={group})"
    );
    assert_eq!(
        host.active_effect_model_count(),
        0,
        "finished Model effect {model_effect_id} must detach its .cvd entity from scene"
    );
    host.arena.scene.unload();
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3 assets"]
fn shipped_pal3_generic_emitters_advance_the_shared_weather_rng() {
    let assets = AssetManager::new(
        crate::openpal3::scene::alpha_test_factory(),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    );
    let rng = assets.weather_graphics().borrow().rng();
    let seed = rng.borrow().state();
    let gameplay = crate::openpal3::combat::CombatRng::new(seed);
    let mut expected = crate::openpal3::combat::particle_shapes::ParticleRng::new(seed);
    for _ in 0..2 {
        let prior = rng.borrow().draws();
        let mut runtime = EffectRuntime::for_assets(&assets, 0.).unwrap();
        runtime
            .spawn_particle("effect/gbparticle/boom000.par", [0.; 3])
            .unwrap();
        runtime.world.advance_to(0.5).unwrap();
        let used = rng.borrow().draws() - prior;
        assert!(used > 0);
        for _ in 0..used {
            expected.next_u15();
        }
        assert_eq!(rng.borrow().state(), expected.state());
    }
    assert_eq!(gameplay.draws(), 0);
    assert_eq!(gameplay.state(), seed);
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_pal3a_pol_battle_effects_mount_with_authored_alpha_tracks() {
    use radiance::{comdef::ISceneExt, scene::CoreScene};
    let assets = AssetManager::new_for_game(
        crate::openpal3::scene::alpha_test_factory(),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    );
    for (effect_id, resource) in [
        (157, r"effect\ct003\ct003.pol"),
        (351, r"effect\jqj\jqj.pol"),
    ] {
        let mut runtime = EffectRuntime::new(
            assets.combat_effect_catalog(),
            assets.vfs_rc(),
            assets.component_factory(),
            0.,
        )
        .unwrap();
        let scene = CoreScene::create();
        scene.load();
        let group = runtime
            .spawn_effect_at(effect_id, [0.; 3])
            .unwrap()
            .unwrap();
        let mut saw_fade = false;
        for frame in 1..=600 {
            runtime.world.advance_to(frame as f32 / 60.).unwrap();
            runtime.sync_models(&scene);
            for (id, pose) in runtime.world.active_model_poses() {
                if pose.resource_name.eq_ignore_ascii_case(resource)
                    && pose.visible
                    && pose.blend_opacity.is_some_and(|alpha| alpha < 1.)
                {
                    let (_, _, model, _) =
                        runtime.model_entities.get(&id).expect("shipped POL mounts");
                    assert!(
                        scene
                            .root_entities()
                            .iter()
                            .any(|root| root.name() == model.name())
                    );
                    saw_fade = true;
                }
            }
            if !runtime.world.group_active(group).unwrap() {
                break;
            }
        }
        assert!(
            saw_fade,
            "shipped effect {effect_id} never faded {resource}"
        );
        assert!(
            runtime.model_entities.is_empty(),
            "finished effect {effect_id} leaked models"
        );
        scene.unload();
    }
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_pal3a_sparticle_layers_submit_and_retire() {
    use radiance::{
        rendering::{BlendMode, ClipSpaceQuadDraw, RenderingEngine},
        scene::Camera,
    };

    #[derive(Default)]
    struct Sink(Vec<ClipSpaceQuadDraw>);

    impl RenderingEngine for Sink {
        fn submit_quads(
            &mut self,
            draws: Vec<ClipSpaceQuadDraw>,
        ) -> Result<(), Vec<ClipSpaceQuadDraw>> {
            self.0 = draws;
            Ok(())
        }
        fn begin_frame(&mut self) {}
        fn end_frame(&mut self) {}
        fn render(
            &mut self,
            _: Option<crosscom::ComRc<radiance::comdef::IScene>>,
            _: radiance::scene::Viewport,
            _: radiance::imgui::ImguiFrame,
        ) {
        }
        fn render_scene_to_target(
            &mut self,
            _: crosscom::ComRc<radiance::comdef::IScene>,
            _: &mut dyn radiance::rendering::RenderTarget,
        ) {
        }
        fn view_extent(&self) -> (u32, u32) {
            (800, 600)
        }
        fn component_factory(&self) -> Rc<dyn radiance::rendering::ComponentFactory> {
            Rc::new(UnusedFactory)
        }
    }

    let assets = AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    );
    let mut runtime = EffectRuntime::new(
        assets.combat_effect_catalog(),
        assets.vfs_rc(),
        assets.component_factory(),
        0.,
    )
    .unwrap();
    let group = runtime.spawn_effect_at(294, [0.; 3]).unwrap().unwrap();
    let camera = Camera::new();
    let mut sink = Sink::default();
    runtime.world.advance_to(0.01).unwrap();
    runtime.world.advance_to(0.1).unwrap();
    assert_eq!(runtime.submit_scene_quads(&mut sink, &camera).unwrap(), 2);
    for draw in &sink.0 {
        assert_eq!(
            draw.material().program(),
            &crate::openpal3::presentation::PAL3_PARTICLE_PROGRAM
        );
        assert_eq!(draw.material().blend(), BlendMode::SourceDestinationAlpha);
        assert!(draw.material().params().fog_exempt);
        assert!(draw.vertices().count() > 0);
    }
    let context = super::super::quad_material::QuadRenderContext {
        fog_enabled: true,
        ..super::super::quad_material::QuadRenderContext::frame_baseline(
            radiance::rendering::MipmapMode::Disabled,
        )
    };
    let projection = super::super::quad_projection::QuadProjection::for_scene(&camera);
    runtime
        .world
        .prepare_quads(&runtime.quad_textures, &camera, &projection, context)
        .unwrap()
        .submit(&mut sink)
        .ok()
        .unwrap();
    assert!(
        sink.0
            .iter()
            .all(|draw| !draw.material().params().fog_exempt)
    );
    let atlas = sink.0[1].vertices().data().to_vec();
    runtime.world.advance_to(0.25).unwrap();
    assert_eq!(runtime.submit_scene_quads(&mut sink, &camera).unwrap(), 2);
    let uv = |stream: &[u8]| stream[16..24].to_vec();
    assert_ne!(uv(&atlas), uv(sink.0[1].vertices().data()));

    runtime.world.advance_to(100.2).unwrap();
    assert!(!runtime.world.group_active(group).unwrap());
    assert_eq!(runtime.submit_scene_quads(&mut sink, &camera).unwrap(), 0);

    let group = runtime.spawn_effect_at(159, [0.; 3]).unwrap().unwrap();
    let mut saw_simple = false;
    let mut saw_sibling = false;
    for frame in 1..=240 {
        runtime
            .world
            .advance_to(100.2 + frame as f32 / 60.)
            .unwrap();
        sink.0.clear();
        runtime.submit_scene_quads(&mut sink, &camera).unwrap();
        saw_simple |= sink
            .0
            .iter()
            .any(|draw| draw.material().debug_name().starts_with("Particle"));
        saw_sibling |= sink
            .0
            .iter()
            .any(|draw| !draw.material().debug_name().starts_with("Particle"))
            || !runtime.world.active_model_poses().is_empty();
        if saw_simple && saw_sibling {
            break;
        }
    }
    assert!(
        saw_simple && saw_sibling,
        "mixed group {group}: SParticle={saw_simple}, sibling={saw_sibling}"
    );

    runtime.world.advance_to(200.).unwrap();
    runtime.spawn_effect_at(156, [0.; 3]).unwrap().unwrap();
    let saw_point_list = (1..=120).any(|frame| {
        runtime.world.advance_to(200. + frame as f32 / 60.).unwrap();
        sink.0.clear();
        runtime.submit_scene_quads(&mut sink, &camera).unwrap();
        sink.0.iter().any(|draw| {
            draw.material().debug_name().starts_with("Particle") && draw.vertices().count() > 0
        })
    });
    assert!(
        saw_point_list,
        "effect 156 should draw its point-list emitter"
    );
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_pal3a_wang_pengxu_activation_pulse_and_revert_artwork() {
    use super::super::{arena::ArenaConfig, battle::PhysicalActor};
    use crate::openpal3::states::{
        magic::MagicState,
        stats::{Attributes, Resources},
    };
    use mini_fs::StoreExt;

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    ));
    let data = assets.stats_data();
    let mut human_clip = assets.vfs().open(&assets.mv3_path("103", "z17")).unwrap();
    assert!(
        fileformats::mv3::read_mv3(&mut human_clip)
            .unwrap()
            .action_desc
            .is_empty()
    );
    assert!(assets.vfs().open(&assets.mv3_path("106", "z17")).is_err());
    assert!(
        assets
            .combat_effect_links()
            .iter()
            .all(|link| link.stages.iter().all(|stage| stage.effect_id != 605))
    );
    let mut magic = MagicState::default();
    assert!(magic.learn(2, 0x10d4, &data));
    let mut actors = std::array::from_fn(|_| None);
    actors[2] = Some(PhysicalActor::new(
        10,
        Attributes {
            hp: 650,
            qi: 100,
            defense: 30,
            speed: 6,
            ..Default::default()
        },
        Resources {
            hp: 250,
            qi: 100,
            ..Default::default()
        },
    ));
    let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0).with_party_magic(magic);
    battle.set_game(crate::GameType::PAL3A);
    let mut formation = [None; ACTOR_SLOTS];
    formation[2] = Some(1);
    let config = ArenaConfig::load(&assets).unwrap();
    let (mut arena, entry) = BattleArena::load_ordinary_entry(
        &assets,
        &config,
        config.select("q01", "q01", 0).unwrap(),
        &formation,
        4. / 3.,
    )
    .unwrap();
    let human = assets.load_role("103", "z1", "human".into(), true).unwrap();
    let beast = assets.load_role("106", "z1", "beast".into(), true).unwrap();
    arena.add_actor(2, human.clone()).unwrap();
    let mut host = BattlePresentationHost::new(arena, BattleCommands::new(battle), entry).unwrap();
    host.arena.scene.load();
    host.arena.scene.set_active(true);
    host.enable_trial_casting(&assets).unwrap();
    host.advance_five_lineup_pulses(FiveLineupPulse::BATTLE_ENTRY_DURATION);

    host.commands
        .battle_mut_for_test()
        .actor_mut_for_test(2)
        .unwrap()
        .vitals
        .current
        .qi = 99;
    assert!(matches!(
        host.commands.battle_mut_for_test().resolve_player_skill(
            2,
            0x10d4,
            SpellTargets::Single(2),
            None,
            &data
        ),
        Err(super::super::magic::SpellError::InsufficientMp)
    ));
    assert!(host.advance(0.).unwrap().party_transforms.is_empty());
    assert!(host.party_lineup_pulse.is_none());
    host.commands
        .battle_mut_for_test()
        .actor_mut_for_test(2)
        .unwrap()
        .vitals
        .current
        .qi = 100;
    host.commands
        .battle_mut_for_test()
        .resolve_player_skill(2, 0x10d4, SpellTargets::Single(2), None, &data)
        .unwrap();
    assert_eq!(host.advance(0.).unwrap().party_transforms, [(2, "106")]);
    let party = host.arena.five_lineup_quads().map(Option::unwrap);
    let enemy = host.arena.enemy_five_lineup_quad().unwrap();
    host.advance_five_lineup_pulses(0.75);
    assert!(party.iter().all(|quad| quad.visible()), "activation pulse");
    assert!(!enemy.visible());
    host.advance_five_lineup_pulses(1.25);
    assert!(host.party_lineup_pulse.is_none());
    assert!(party.iter().all(|quad| !quad.visible()));
    host.apply_party_transform(2, beast.clone()).unwrap();
    assert!(!host.effects.as_mut().unwrap().world.has_active_quads());
    for turn in 1..=5 {
        host.commands
            .battle_mut_for_test()
            .process_poison_turn(2)
            .unwrap();
        if turn < 5 {
            assert!(host.advance(0.).unwrap().party_transforms.is_empty());
        }
    }

    let rest = beast.transform().borrow().position();
    let current = Vec3::new(rest.x - 29., rest.y + 13., rest.z + 47.);
    beast.transform().borrow_mut().set_position(&current);
    assert_eq!(host.advance(0.).unwrap().party_transforms, [(2, "103")]);
    assert!(host.party_lineup_pulse.is_none());
    host.apply_party_transform(2, human.clone()).unwrap();
    let restored = human.transform().borrow().position();
    assert_eq!(
        [restored.x, restored.y, restored.z],
        [current.x, current.y, current.z]
    );
    assert_eq!(
        host.commands.battle().actor(2).unwrap().vitals.current.hp,
        250
    );

    let mut expected = EffectRuntime::new(
        assets.combat_effect_catalog(),
        assets.vfs_rc(),
        assets.component_factory(),
        host.time,
    )
    .unwrap();
    expected
        .spawn_effect_at(605, [-current.x, current.y, -current.z])
        .unwrap()
        .unwrap();
    let camera = host.arena.scene.camera();
    let actual = host.effects.as_mut().unwrap();
    let mut saw_cylinders = false;
    let mut saw_particles = false;
    let mut saw_reference_actor_action = false;
    for frame in 1..=150 {
        let now = host.time + frame as f32 / 60.;
        let mut actual_sink = QuadSink::default();
        let mut expected_sink = QuadSink::default();
        actual.world.advance_to(now).unwrap();
        expected.world.advance_to(now).unwrap();
        assert!(actual.world.take_action_commands().is_empty());
        saw_reference_actor_action |= expected.world.take_action_commands().iter().any(|command| {
            matches!(command, super::super::action_playback::ActionCommand::Start { slot: 2, clip: Some(clip) } if clip == "z17")
        });
        actual
            .submit_scene_quads(&mut actual_sink, &camera)
            .unwrap();
        expected
            .submit_scene_quads(&mut expected_sink, &camera)
            .unwrap();
        let actual: Vec<_> = actual_sink.batches.iter().flatten().collect();
        let expected: Vec<_> = expected_sink.batches.iter().flatten().collect();
        assert_eq!(
            actual.len(),
            expected.len(),
            "group 605 packets at frame {frame}"
        );
        for (actual, expected) in actual.into_iter().zip(expected) {
            let texture = expected.material().textures()[0].name();
            saw_cylinders |= texture
                .to_ascii_lowercase()
                .ends_with("/effect/guang12.tga");
            saw_particles |= expected.material().program_spec()
                == &crate::openpal3::presentation::PAL3_PARTICLE_PROGRAM;
            assert_eq!(actual.material().textures()[0].name(), texture);
            assert_eq!(actual.vertices().data(), expected.vertices().data());
            assert_eq!(actual.local_to_clip(), expected.local_to_clip());
        }
    }
    assert!(saw_cylinders && saw_particles && saw_reference_actor_action);
    host.arena.scene.unload();
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_pal3a_enemy_field_spell_pulses_only_enemy_lineup() {
    use super::super::{arena::ArenaConfig, battle::PhysicalActor};
    use crate::openpal3::states::stats::{Attributes, Resources};

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    ));
    let data = assets.stats_data();
    let role = data.combat_role(705).unwrap();
    let profile = EnemyAiProfile::from_role(role);
    let spell = 266;
    assert!(profile.spells.contains(&spell));
    assert_eq!(
        assets.combat_effect_links().get(spell).unwrap().stages[0].effect_id,
        104
    );
    let mut actors = std::array::from_fn(|_| None);
    let mut formation = [None; ACTOR_SLOTS];
    for (slot, role_id) in [(0, 101), (5, role.id)] {
        let mut actor = PhysicalActor::new(
            30,
            Attributes {
                hp: 1000,
                mp: 1000,
                speed: 20,
                ..Default::default()
            },
            Resources {
                hp: 1000,
                mp: 1000,
                ..Default::default()
            },
        );
        actor.role_id = Some(role_id);
        actor.formation = 1;
        actors[slot] = Some(actor);
        formation[slot] = Some(1);
    }
    let config = ArenaConfig::load(&assets).unwrap();
    let (mut arena, entry) = BattleArena::load_ordinary_entry(
        &assets,
        &config,
        config.select("q01", "q01", 0).unwrap(),
        &formation,
        4. / 3.,
    )
    .unwrap();
    for (slot, model) in [(0, "101"), (5, role.model.as_str())] {
        arena
            .add_actor(
                slot,
                assets.load_role(model, "z1", model.into(), true).unwrap(),
            )
            .unwrap();
    }
    let mut battle = BattleState::new(actors, Opening::EnemiesReady, 1, 0);
    battle.set_game(crate::GameType::PAL3A);
    let mut host = BattlePresentationHost::new(arena, BattleCommands::new(battle), entry).unwrap();
    host.arena.scene.load();
    host.arena.scene.set_active(true);
    host.enable_trial_casting(&assets).unwrap();
    for _ in 0..180 {
        host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
        if host.entry_finished() {
            break;
        }
    }
    assert!(host.entry_finished());
    host.advance_five_lineup_pulses(FiveLineupPulse::BATTLE_ENTRY_DURATION);
    let party = host.arena.five_lineup_quads().map(Option::unwrap);
    let enemy = host.arena.enemy_five_lineup_quad().unwrap();
    assert!(party.iter().all(|quad| !quad.visible()) && !enemy.visible());

    let mut targets = [false; ACTOR_SLOTS];
    targets[0] = true;
    let cast = host
        .commands
        .queue_enemy_spell(5, &profile, spell, SpellTargets::Group(targets), &data)
        .unwrap();
    host.queued[5] = Some(cast);
    let mut began = None;
    let mut saw_enemy = false;
    let mut expired = false;
    for _ in 0..480 {
        host.arena.scene.update(1. / 60.);
        host.advance(1. / 60.).unwrap();
        assert!(host.blocked().is_none(), "{:?}", host.blocked());
        assert!(
            party.iter().all(|quad| !quad.visible()),
            "enemy spell pulsed the party array"
        );
        if host.enemy_lineup_pulse.is_some() {
            assert!(!expired, "enemy pulse restarted");
            began.get_or_insert(host.time);
            saw_enemy |= enemy.visible();
        } else if let Some(began) = began.take() {
            assert!((host.time - began - 2.).abs() <= 1. / 60. + 0.0001);
            assert!(!enemy.visible());
            expired = true;
        }
        if expired && host.commands.battle().five_lineup_owner() == 2 {
            break;
        }
    }
    assert!(saw_enemy, "the shipped enemy ring must become visible");
    assert!(expired && host.enemy_lineup_pulse.is_none());
    assert_eq!(host.commands.battle().five_lineup_owner(), 2);
    host.arena.scene.unload();
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_pal3a_self_destruct_starts_both_retail_effect_groups() {
    use super::super::{arena::ArenaConfig, battle::PhysicalActor};
    use crate::openpal3::states::stats::{Attributes, Resources};

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    ));
    let data = assets.stats_data();
    let links = assets.combat_effect_links();
    assert!(links.iter().all(|link| {
        link.stages
            .iter()
            .all(|stage| !matches!(stage.effect_id, 324 | 325))
    }));
    let role = data.combat_role(7312).unwrap();
    let profile = EnemyAiProfile::from_role(role);
    let mut actors = std::array::from_fn(|_| None);
    let mut formation = [None; ACTOR_SLOTS];
    let attrs = Attributes {
        hp: 10000,
        mp: 10000,
        speed: 20,
        ..Default::default()
    };
    let resources = Resources {
        hp: 10000,
        mp: 10000,
        ..Default::default()
    };
    for (slot, role_id) in [(0, 101), (5, role.id)] {
        let mut actor = PhysicalActor::new(30, attrs, resources);
        actor.role_id = Some(role_id);
        actor.formation = 1;
        actors[slot] = Some(actor);
        formation[slot] = Some(1);
    }
    let config = ArenaConfig::load(&assets).unwrap();
    let (mut arena, entry) = BattleArena::load_ordinary_entry(
        &assets,
        &config,
        config.select("q01", "q01", 0).unwrap(),
        &formation,
        4. / 3.,
    )
    .unwrap();
    for (slot, model) in [(0, "101"), (5, role.model.as_str())] {
        arena
            .add_actor(
                slot,
                assets.load_role(model, "z1", model.into(), true).unwrap(),
            )
            .unwrap();
    }
    let mut battle = BattleState::new(actors, Opening::EnemiesReady, 1, 0);
    battle.set_game(crate::GameType::PAL3A);
    let mut host = BattlePresentationHost::new(arena, BattleCommands::new(battle), entry).unwrap();
    host.arena.scene.load();
    host.arena.scene.set_active(true);
    host.enable_trial_casting(&assets).unwrap();
    for _ in 0..180 {
        host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
        if host.entry_finished() {
            break;
        }
    }
    assert!(host.entry_finished());
    let mut targets = [false; ACTOR_SLOTS];
    targets[0] = true;
    assert_eq!(data.magic(308).unwrap().target_mode, 4);
    let cast = host
        .commands
        .queue_enemy_spell(5, &profile, 308, SpellTargets::Group(targets), &data)
        .unwrap();
    host.queued[5] = Some(cast);
    let caster = host.arena.actor(5).unwrap();
    let rest = caster.transform().borrow().position();
    let mut origin = None;
    for _ in 0..1200 {
        host.arena.scene.update(1. / 60.);
        if host.casts[5].is_some() {
            caster.transform().borrow_mut().set_position(&Vec3::new(
                rest.x + 17.,
                rest.y + 2.,
                rest.z - 53.,
            ));
        }
        let pos = caster.transform().borrow().position();
        let start = host.time;
        host.advance(1. / 60.).unwrap();
        if host.commands.battle().actor(5).unwrap().vitals.current.hp == 0 {
            origin = Some((start, [-pos.x, pos.y, -pos.z]));
            break;
        }
    }
    let (start, pos) = origin.expect("spell 308 must self-destruct");
    assert_ne!(pos, [-rest.x, rest.y, -rest.z]);
    let mut reference = EffectRuntime::new(
        assets.combat_effect_catalog(),
        assets.vfs_rc(),
        assets.component_factory(),
        start,
    )
    .unwrap();
    for id in [324, 325] {
        reference.spawn_effect_at(id, pos).unwrap().unwrap();
    }

    let camera = host.arena.scene.camera();
    let effects = host.effects.as_mut().unwrap();
    let mut seen = [false; 2];
    for frame in 0..120 {
        let now = host.time + frame as f32 / 60.;
        let mut actual = QuadSink::default();
        let mut expected = QuadSink::default();
        effects.world.advance_to(now).unwrap();
        reference.world.advance_to(now).unwrap();
        effects.submit_scene_quads(&mut actual, &camera).unwrap();
        reference
            .submit_scene_quads(&mut expected, &camera)
            .unwrap();
        for (index, texture) in ["/effect/heiquan.tga", "/effect/14g.tga"]
            .into_iter()
            .enumerate()
        {
            let vertices = |sink: &QuadSink| {
                sink.batches
                    .iter()
                    .flatten()
                    .filter(|draw| {
                        draw.material().textures()[0]
                            .name()
                            .to_ascii_lowercase()
                            .ends_with(texture)
                    })
                    .map(|draw| draw.vertices().data().to_vec())
                    .collect::<Vec<_>>()
            };
            let expected = vertices(&expected);
            assert_eq!(vertices(&actual), expected, "{texture} at frame {frame}");
            seen[index] |= !expected.is_empty();
        }
        if seen == [true; 2] {
            break;
        }
    }
    assert_eq!(seen, [true; 2], "both retail groups must draw");
    host.arena.scene.unload();
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_pal3a_boss_713_draws_approach_and_return_departures() {
    use super::super::{
        arena::ArenaConfig, battle::PhysicalActor, movement::length, timeline::READY_THRESHOLD,
    };
    use crate::openpal3::states::stats::{Attributes, Resources};

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    ));
    let data = assets.stats_data();
    let boss = data.combat_role(713).unwrap();
    assert_eq!(boss.model, "B13");
    let mut actors = std::array::from_fn(|_| None);
    let mut formation = [None; ACTOR_SLOTS];
    for (slot, role_id) in [(0, None), (5, Some(713))] {
        let mut actor = PhysicalActor::new(
            20,
            Attributes {
                hp: 10000,
                attack: 350,
                defense: 30,
                speed: 20,
                ..Default::default()
            },
            Resources {
                hp: 10000,
                ..Default::default()
            },
        );
        actor.formation = 1;
        actor.role_id = role_id;
        actors[slot] = Some(actor);
        formation[slot] = Some(1);
    }
    let config = ArenaConfig::load(&assets).unwrap();
    let (mut arena, entry) = BattleArena::load_ordinary_entry(
        &assets,
        &config,
        config.select("q01", "q01", 0).unwrap(),
        &formation,
        4. / 3.,
    )
    .unwrap();
    for (slot, model) in [(0, "101"), (5, boss.model.as_str())] {
        arena
            .add_actor(
                slot,
                assets.load_role(model, "z1", model.into(), true).unwrap(),
            )
            .unwrap();
    }
    let mut battle = BattleState::new(actors, Opening::EnemiesReady, 1, 0);
    battle.set_game(crate::GameType::PAL3A);
    let mut host =
        Box::new(BattlePresentationHost::new(arena, BattleCommands::new(battle), entry).unwrap());
    host.arena.scene.load();
    host.arena.scene.set_active(true);
    // Isolate departure artwork from the role's separate attack-marker cue, which
    // also uses guang1.tga.
    host.effects = Some(
        EffectRuntime::new(
            assets.combat_effect_catalog(),
            assets.vfs_rc(),
            assets.component_factory(),
            host.time,
        )
        .unwrap(),
    );
    for _ in 0..180 {
        host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
        if host.entry_finished() {
            break;
        }
    }
    assert!(host.entry_finished());
    host.commands
        .battle_mut_for_test()
        .timeline_mut()
        .set_progress(5, READY_THRESHOLD, 0, false);
    host.queue_attack(5, 0).unwrap();
    let attacker = host.arena.actor(5).unwrap();
    let controller = RoleController::get_role_controller(attacker.clone()).unwrap();
    let controller = controller.inner::<RoleController>();
    let pre_attack = super::super::action_clips::CombatActionClips::PAL3A.pre_attack;
    assert!(
        !controller.prepare_anim(pre_attack),
        "B13 lacks the blink's requested pre-attack clip"
    );
    assert!(controller.prepare_anim("z3"));
    let blink_sound = assets.load_snd_data("we014").unwrap();
    assert!(blink_sound.starts_with(b"RIFF"));
    let rest = host.arena.rest_positions[5].unwrap();
    let packets = |sink: &QuadSink| {
        sink.batches
            .iter()
            .flatten()
            .filter_map(|draw| {
                draw.material().textures()[0]
                    .name()
                    .to_ascii_lowercase()
                    .ends_with("/effect/guang1.tga")
                    .then(|| draw.vertices().data().to_vec())
            })
            .collect::<Vec<_>>()
    };
    let mut reference = EffectRuntime::new(
        assets.combat_effect_catalog(),
        assets.vfs_rc(),
        assets.component_factory(),
        host.time,
    )
    .unwrap();
    let mut saw_hit = false;
    let mut departures = [false; 2];
    let mut saw_artwork = [false; 2];
    let mut returned = false;
    for _ in 0..600 {
        host.arena.scene.update(1. / 60.);
        let before = attacker.transform().borrow().position();
        let report = host.advance(1. / 60.).unwrap();
        assert!(host.blocked().is_none(), "{:?}", host.blocked());
        for (_, step) in report.melees {
            if let Some(travel) = step.travel {
                assert_ne!(travel.start_sound.map(|sound| sound.name), Some("we014"));
                assert_ne!(travel.stop_sound, Some("we014"));
            }
            if step.travel.is_some_and(|travel| travel.start_animation) {
                let leg = usize::from(saw_hit);
                assert!(!departures[leg], "duplicate departure on leg {leg}");
                departures[leg] = true;
                let distance_from_rest = length(Vec3::sub(&before, &rest));
                if leg == 0 {
                    assert!(distance_from_rest < 0.001);
                } else {
                    assert!(distance_from_rest >= 2.);
                }
                let moved_to = attacker.transform().borrow().position();
                assert!(length(Vec3::sub(&moved_to, &before)) > 0.);
                assert_eq!(controller.active_animation_name(), "z3");
                assert_eq!(controller.model_alpha(), None);
                reference
                    .spawn_effect_at(221, [-before.x, before.y - 20., -before.z])
                    .unwrap()
                    .unwrap();
            }
            saw_hit |= step.hits.iter().any(|hit| hit.hp_change < 0);
            returned |= step.finished;
        }
        let camera = host.arena.scene.camera();
        let mut actual = QuadSink::default();
        let mut expected = QuadSink::default();
        host.effects
            .as_mut()
            .unwrap()
            .submit_scene_quads(&mut actual, &camera)
            .unwrap();
        reference.world.advance_to(host.time).unwrap();
        reference
            .submit_scene_quads(&mut expected, &camera)
            .unwrap();
        let expected = packets(&expected);
        assert!(
            packets(&actual) == expected,
            "departure draw mismatch at time {}, approach/return started: {departures:?}",
            host.time,
        );
        if departures[0] {
            saw_artwork[usize::from(departures[1])] |= !expected.is_empty();
        }
        if returned {
            break;
        }
    }
    assert!(saw_hit && returned && host.arena.actor_at_rest(5).unwrap());
    assert_eq!(departures, [true; 2]);
    assert_eq!(
        saw_artwork, [true; 2],
        "shipped group 221 must draw on both legs"
    );
    host.arena.scene.unload();
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_pal3a_enemy_attack_marker_draws_ground_cue_at_target_rest() {
    use super::super::{arena::ArenaConfig, battle::PhysicalActor, timeline::READY_THRESHOLD};
    use crate::openpal3::states::stats::{Attributes, Resources};

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    ));
    let data = assets.stats_data();
    let catalog = assets.combat_effect_catalog();
    for (role_id, group, texture, lands) in [
        (7312, 273, "/effect/dongdongbo.tga", true),
        (7301, 216, "/effect/boom13.tga", false),
    ] {
        let enemy = data.combat_role(role_id).unwrap();
        let mut actors = std::array::from_fn(|_| None);
        let mut formation = [None; ACTOR_SLOTS];
        for slot in [0, 5] {
            let mut actor = PhysicalActor::new(
                20,
                Attributes {
                    hp: 10000,
                    attack: 350,
                    defense: 30,
                    speed: 20,
                    ..Default::default()
                },
                Resources {
                    hp: 10000,
                    ..Default::default()
                },
            );
            actor.formation = 1;
            actors[slot] = Some(actor);
            formation[slot] = Some(1);
        }
        actors[5].as_mut().unwrap().role_id = Some(role_id);
        let config = ArenaConfig::load(&assets).unwrap();
        let (mut arena, entry) = BattleArena::load_ordinary_entry(
            &assets,
            &config,
            config.select("q01", "q01", 0).unwrap(),
            &formation,
            4. / 3.,
        )
        .unwrap();
        for (slot, model) in [(0, "101"), (5, enemy.model.as_str())] {
            arena
                .add_actor(
                    slot,
                    assets.load_role(model, "z1", model.into(), true).unwrap(),
                )
                .unwrap();
        }
        let mut battle = BattleState::new(actors, Opening::EnemiesReady, 1, 0);
        battle.set_game(crate::GameType::PAL3A);
        let mut host = Box::new(
            BattlePresentationHost::new(arena, BattleCommands::new(battle), entry).unwrap(),
        );
        host.arena.scene.load();
        host.arena.scene.set_active(true);
        host.enable_trial_casting(&assets).unwrap();
        for _ in 0..180 {
            host.advance(1. / 60.).unwrap();
            host.arena.scene.update(1. / 60.);
            if host.entry_finished() {
                break;
            }
        }
        assert!(host.entry_finished());
        host.commands
            .battle_mut_for_test()
            .timeline_mut()
            .set_progress(5, READY_THRESHOLD, 0, false);
        host.queue_attack(5, 0).unwrap();
        let target = host.arena.actor(0).unwrap();
        let rest = host.arena.visual_anchors().actor_rest[0].unwrap();
        let displaced = Vec3::new(
            -rest[0] + if lands { 8. } else { 20. },
            rest[1] + 2.,
            -rest[2] - 3.,
        );
        let packets = |sink: &QuadSink| {
            sink.batches
                .iter()
                .flatten()
                .filter_map(|draw| {
                    draw.material().textures()[0]
                        .name()
                        .to_ascii_lowercase()
                        .ends_with(texture)
                        .then(|| draw.vertices().data().to_vec())
                })
                .collect::<Vec<_>>()
        };
        let mut marker_time = None;
        for _ in 0..600 {
            host.arena.scene.update(1. / 60.);
            target.transform().borrow_mut().set_position(&displaced);
            let step = host.advance(1. / 60.).unwrap();
            assert!(host.blocked().is_none(), "{:?}", host.blocked());
            if let Some(hit) = step.melees.iter().flat_map(|(_, step)| &step.hits).next() {
                assert_eq!(hit.recipient, lands.then_some(0));
                marker_time = Some(host.time);
                break;
            }
            let mut sink = QuadSink::default();
            host.effects
                .as_mut()
                .unwrap()
                .submit_scene_quads(&mut sink, &host.arena.scene.camera())
                .unwrap();
            assert!(
                packets(&sink).is_empty(),
                "{role_id} drew before its attack marker"
            );
        }
        let marker_time = marker_time.expect("shipped enemy melee must reach its attack marker");
        let mut reference = EffectRuntime::new(
            catalog.clone(),
            assets.vfs_rc(),
            assets.component_factory(),
            marker_time,
        )
        .unwrap();
        reference
            .spawn_effect_at(group, [rest[0], 0., rest[2]])
            .unwrap()
            .unwrap();
        let camera = host.arena.scene.camera();
        let effects = host.effects.as_mut().unwrap();
        let mut saw_artwork = false;
        for frame in 0..60 {
            let now = marker_time + frame as f32 / 60.;
            let mut actual = QuadSink::default();
            let mut expected = QuadSink::default();
            effects.world.advance_to(now).unwrap();
            reference.world.advance_to(now).unwrap();
            effects.submit_scene_quads(&mut actual, &camera).unwrap();
            reference
                .submit_scene_quads(&mut expected, &camera)
                .unwrap();
            let expected = packets(&expected);
            assert!(packets(&actual) == expected, "{role_id} frame {frame}");
            saw_artwork |= !expected.is_empty();
        }
        assert!(saw_artwork, "shipped group {group} must draw");
        host.arena.scene.unload();
    }
}

#[test]
#[ignore = "requires PAL3A_ASSET_PATH"]
fn shipped_pal3a_protect_title_credits_pre_hit_pose_even_if_attack_misses() {
    use super::super::{arena::ArenaConfig, battle::PhysicalActor, timeline::READY_THRESHOLD};
    use crate::openpal3::states::{
        persistent_state::PersistentState,
        stats::{Attributes, Resources},
    };

    let game = crate::GameType::PAL3A;
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        game,
    ));
    let data = assets.stats_data();
    let enemy = data.combat_role(7312).unwrap();
    let mut actors = std::array::from_fn(|_| None);
    let mut formation = [None; ACTOR_SLOTS];
    let models = [(0, "101", 6u8), (1, "102", 2), (5, enemy.model.as_str(), 1)];
    for (slot, _, rank) in models {
        let mut actor = PhysicalActor::new(
            20,
            Attributes {
                hp: 1000,
                speed: 20,
                ..Default::default()
            },
            Resources {
                hp: if slot == 1 { 100 } else { 1000 },
                ..Default::default()
            },
        );
        actor.formation = i32::from(rank);
        if slot == 5 {
            actor.role_id = Some(enemy.id);
        }
        actors[slot] = Some(actor);
        formation[slot] = Some(rank);
    }
    let config = ArenaConfig::load(&assets).unwrap();
    let (mut arena, entry) = BattleArena::load_ordinary_entry(
        &assets,
        &config,
        config.select("q01", "q01", 0).unwrap(),
        &formation,
        4. / 3.,
    )
    .unwrap();
    for (slot, model, _) in models {
        arena
            .add_actor(
                slot,
                assets.load_role(model, "z1", model.into(), true).unwrap(),
            )
            .unwrap();
    }
    let mut battle = BattleState::new(actors, Opening::EnemiesReady, 1, 0);
    battle.set_game(game);
    assert!(battle.set_protect_target(Some(1)));
    let mut host =
        Box::new(BattlePresentationHost::new(arena, BattleCommands::new(battle), entry).unwrap());
    host.arena.scene.load();
    host.arena.scene.set_active(true);
    for _ in 0..180 {
        host.advance(1. / 60.).unwrap();
        host.arena.scene.update(1. / 60.);
        if host.entry_finished() {
            break;
        }
    }
    assert!(host.entry_finished());
    host.commands
        .battle_mut_for_test()
        .timeline_mut()
        .set_progress(5, READY_THRESHOLD, 0, false);
    let attack = host.queue_attack(5, 1).unwrap();
    let heroine = host.arena.actor(1).unwrap();
    let rest = heroine.transform().borrow().position();
    let attacker = host.arena.actor(5).unwrap();
    let place_attacker = |offset| {
        attacker
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(rest.x + offset, rest.y, rest.z));
    };
    place_attacker(120.);
    for _ in 0..15 {
        let frame = host.advance(0.).unwrap();
        assert_eq!(frame.protect_actions, 0);
        if host.melees[5].is_some() {
            break;
        }
    }
    assert!(host.melees[5].is_some());
    let mut probe = PresentationHostStep::default();
    for boundary in [50., 120.] {
        place_attacker(boundary);
        host.advance_protect_admission(5, attack, &mut probe)
            .unwrap();
        assert_eq!(probe.protect_actions, 0);
    }
    place_attacker(80.);
    assert!(host.actor_tasks[0].acquire(777, true));
    host.advance_protect_admission(5, attack, &mut probe)
        .unwrap();
    assert_eq!(probe.protect_actions, 0);
    host.actor_tasks[0].release(777).unwrap();
    let step = host.advance(0.).unwrap();
    assert_eq!(step.protect_actions, 1);
    assert!(step.melees.iter().all(|(_, action)| action.hits.is_empty()));
    assert_eq!(
        host.actor_tasks[0].owner(),
        Some((attack.task_owner(), true))
    );

    let mut state = PersistentState::new(game.app_name().into());
    state.record_protect_title(99, &data);
    assert_eq!(state.inventory().quantity(6626), 0);
    let mut state: PersistentState =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    state.record_protect_title(step.protect_actions, &data);
    assert_eq!(state.inventory().quantity(6626), 1);
    let mut earned: PersistentState =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    earned.record_protect_title(100, &data);
    assert_eq!(earned.inventory().quantity(6626), 1);
    let mut pal3 = PersistentState::new(crate::GameType::PAL3.app_name().into());
    pal3.record_protect_title(100, &data);
    assert_eq!(pal3.inventory().quantity(6626), 0);

    let role = RoleController::get_role_controller(host.arena.actor(0).unwrap()).unwrap();
    let mut saw_move_in = false;
    let mut saw_pose = false;
    let mut saw_miss = false;
    for _ in 0..600 {
        // Keep the later hit ineligible without changing the already submitted task.
        heroine
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(rest.x + 30., rest.y, rest.z));
        host.arena.scene.update(1. / 60.);
        let step = host.advance(1. / 60.).unwrap();
        assert_eq!(step.protect_actions, 0);
        saw_move_in |= !host.arena.actor_at_rest(0).unwrap();
        saw_pose |= role.inner::<RoleController>().active_animation_name() == "z062";
        for hit in step.melees.iter().flat_map(|(_, action)| &action.hits) {
            assert!(!hit.protected);
            assert!(hit.recipient.is_none());
            saw_miss = true;
        }
        if host.melees[5].is_none() && host.actor_tasks[0].owner().is_none() {
            break;
        }
    }
    assert!(saw_move_in && saw_pose && saw_miss);
    assert!(host.actor_tasks[0].owner().is_none());
    assert!(host.arena.actor_at_rest(0).unwrap());
    host.arena.scene.unload();
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_pal3a_party_melee_critical_draws_group_470_at_impact() {
    use super::super::{arena::ArenaConfig, battle::PhysicalActor, timeline::READY_THRESHOLD};
    use crate::openpal3::states::stats::{Attributes, Resources};

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    ));
    let catalog = assets.combat_effect_catalog();
    for (critical, lands) in [(true, true), (false, true), (true, false)] {
        let mut actors = std::array::from_fn(|_| None);
        let mut formation = [None; ACTOR_SLOTS];
        let attrs = Attributes {
            hp: 10000,
            attack: 350,
            defense: 30,
            speed: 20,
            ..Default::default()
        };
        for slot in [0, 5] {
            let mut actor = PhysicalActor::new(
                20,
                attrs,
                Resources {
                    hp: 10000,
                    ..Default::default()
                },
            );
            actor.formation = 1;
            actors[slot] = Some(actor);
            formation[slot] = Some(1);
        }
        actors[0].as_mut().unwrap().attributes.luck = if critical { 200 } else { 0 };
        let role = assets.stats_data();
        let enemy = role.combat_role(7312).unwrap();
        actors[5].as_mut().unwrap().role_id = Some(enemy.id);
        let config = ArenaConfig::load(&assets).unwrap();
        let (mut arena, entry) = BattleArena::load_ordinary_entry(
            &assets,
            &config,
            config.select("q01", "q01", 0).unwrap(),
            &formation,
            4. / 3.,
        )
        .unwrap();
        for (slot, model) in [(0, "101"), (5, enemy.model.as_str())] {
            arena
                .add_actor(
                    slot,
                    assets.load_role(model, "z1", model.into(), true).unwrap(),
                )
                .unwrap();
        }
        let mut battle = BattleState::new(actors, Opening::EnemiesReady, 1, 0);
        battle.set_game(crate::GameType::PAL3A);
        let mut host = Box::new(
            BattlePresentationHost::new(arena, BattleCommands::new(battle), entry).unwrap(),
        );
        host.arena.scene.load();
        host.arena.scene.set_active(true);
        host.enable_trial_casting(&assets).unwrap();
        for _ in 0..180 {
            host.advance(1. / 60.).unwrap();
            host.arena.scene.update(1. / 60.);
            if host.entry_finished() {
                break;
            }
        }
        assert!(host.entry_finished());
        host.commands
            .battle_mut_for_test()
            .timeline_mut()
            .set_progress(0, READY_THRESHOLD, 0, false);
        host.queue_attack_command(0, 5).unwrap();
        let target = host.arena.actor(5).unwrap();
        let rest = target.transform().borrow().position();
        let displaced = Vec3::new(
            rest.x + if lands { 8. } else { 20. },
            rest.y + 2.,
            rest.z - 3.,
        );
        let mut impact = None;
        for _ in 0..600 {
            host.arena.scene.update(1. / 60.);
            target.transform().borrow_mut().set_position(&displaced);
            let step = host.advance(1. / 60.).unwrap();
            let critical_cues = step
                .melees
                .iter()
                .flat_map(|(_, melee)| &melee.attack_sounds)
                .filter(|&&sound| sound == "wd036")
                .count();
            if let Some(hit) = step.melees.iter().flat_map(|(_, step)| &step.hits).next() {
                assert_eq!(hit.critical, critical);
                assert_eq!(critical_cues, usize::from(critical));
                assert_eq!(hit.recipient, lands.then_some(5));
                assert_eq!(hit.hp_change < 0, lands);
                impact = Some(host.time);
                break;
            }
            assert_eq!(critical_cues, 0);
        }
        let impact = impact.expect("shipped melee must reach its hit marker");
        assert!(impact > 0.3, "impact must occur after the debris duration");
        let mut reference = EffectRuntime::new(
            catalog.clone(),
            assets.vfs_rc(),
            assets.component_factory(),
            impact,
        )
        .unwrap();
        reference
            .spawn_effect_at(470, [-displaced.x, displaced.y, -displaced.z])
            .unwrap()
            .unwrap();

        let camera = host.arena.scene.camera();
        let effects = host.effects.as_mut().unwrap();
        let mut textures = std::collections::BTreeSet::new();
        for frame in 0..90 {
            let now = impact + frame as f32 / 60.;
            let mut actual = QuadSink::default();
            let mut expected = QuadSink::default();
            effects.world.advance_to(now).unwrap();
            reference.world.advance_to(now).unwrap();
            effects.submit_scene_quads(&mut actual, &camera).unwrap();
            reference
                .submit_scene_quads(&mut expected, &camera)
                .unwrap();
            let packets = |sink: &QuadSink| {
                sink.batches
                    .iter()
                    .flatten()
                    .map(|draw| {
                        (
                            draw.material().textures()[0].name().to_ascii_lowercase(),
                            draw.vertices().data().to_vec(),
                            *draw.local_to_clip(),
                        )
                    })
                    .collect::<Vec<_>>()
            };
            let expected = packets(&expected);
            let debris = actual.batches.iter().flatten().find(|draw| {
                draw.material().textures()[0]
                    .name()
                    .to_ascii_lowercase()
                    .ends_with("/effect/yunshi1.tga")
            });
            match frame {
                0 | 21 => assert!(
                    debris.is_none(),
                    "debris outside its lifetime at frame {frame}"
                ),
                1 | 10 if critical && lands => {
                    let vertices = debris
                        .expect("missing debris during its lifetime")
                        .vertices();
                    assert_eq!(vertices.count(), 20 * 20 * 6);
                    let alpha = i32::from(vertices.data()[15]);
                    assert!(
                        (alpha - (255 - frame * 15)).abs() <= 1,
                        "alpha at frame {frame}: {alpha}"
                    );
                }
                _ => {}
            }
            if critical && lands {
                assert!(
                    packets(&actual) == expected,
                    "group 470 packets at frame {frame}"
                );
            } else {
                assert!(packets(&actual).is_empty());
            }
            textures.extend(expected.into_iter().map(|(texture, _, _)| texture));
        }
        for texture in ["boom5.tga", "guang1.tga", "yunshi1.tga"] {
            assert!(
                textures.iter().any(|name| name.ends_with(texture)),
                "{texture}: {textures:?}"
            );
        }
        host.arena.scene.unload();
    }
}

#[cfg(not(vita))]
#[derive(Default)]
struct QuadSink {
    batches: Vec<Vec<radiance::rendering::ClipSpaceQuadDraw>>,
}

#[cfg(not(vita))]
impl radiance::rendering::RenderingEngine for QuadSink {
    fn submit_quads(
        &mut self,
        draws: Vec<radiance::rendering::ClipSpaceQuadDraw>,
    ) -> Result<(), Vec<radiance::rendering::ClipSpaceQuadDraw>> {
        self.batches.push(draws);
        Ok(())
    }
    fn begin_frame(&mut self) {}
    fn end_frame(&mut self) {}
    fn render(
        &mut self,
        _: Option<crosscom::ComRc<radiance::comdef::IScene>>,
        _: radiance::scene::Viewport,
        _: radiance::imgui::ImguiFrame,
    ) {
    }
    fn render_scene_to_target(
        &mut self,
        _: crosscom::ComRc<radiance::comdef::IScene>,
        _: &mut dyn radiance::rendering::RenderTarget,
    ) {
    }
    fn view_extent(&self) -> (u32, u32) {
        (800, 600)
    }
    fn component_factory(&self) -> Rc<dyn radiance::rendering::ComponentFactory> {
        Rc::new(UnusedFactory)
    }
    fn capture_last_frame(&mut self) -> Option<radiance::rendering::CapturedFrame> {
        None
    }
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires local shipped PAL3A assets"]
fn shipped_pal3a_battle_presentation_host_runs_live_effects() {
    use super::super::arena::{ArenaConfig, BattleArena};
    use super::super::battle::{BattleState, PhysicalActor};
    use super::super::camera::EntryCamera;
    use super::super::commands::BattleCommands;
    use super::super::effect_world::{EffectPlan, EffectWorldError};
    use super::super::timeline::Opening;
    use fileformats::pal3::effect::EffectKind;
    use mini_fs::StoreExt;

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    ));
    let catalog = assets.combat_effect_catalog();

    let mut supported = 0usize;
    let mut unsupported = 0usize;
    let mut probe_effects = Vec::new();
    let mut particle_err = None;
    for id in 1..=3000i32 {
        let Some(effect) = catalog.effect(id) else {
            continue;
        };
        match EffectPlan::prepare(&catalog, id) {
            Ok(plan) => {
                supported += 1;
                for target_kind in [
                    EffectKind::Quad,
                    EffectKind::Particle,
                    EffectKind::Cylinder,
                    EffectKind::Model,
                ] {
                    if !probe_effects.iter().any(|(kind, _)| *kind == target_kind)
                        && effect.objects.iter().any(|object| {
                            catalog
                                .template(object.template_id)
                                .is_some_and(|template| template.kind == target_kind)
                                && !object.tracks.is_empty()
                                && (target_kind != EffectKind::Model
                                    || object
                                        .tracks
                                        .iter()
                                        .any(|track| f32::from_bits(track.words[1]) > 0.0))
                        })
                    {
                        let assets_exist = match target_kind {
                            EffectKind::Model => {
                                !plan.model_resource_names().is_empty()
                                    && plan.model_resource_names().iter().all(|name| {
                                        let vfs_path = format!(
                                            "/basedata/basedata/{}",
                                            name.replace('\\', "/")
                                        );
                                        assets.vfs().open(&vfs_path).is_ok()
                                    })
                            }
                            EffectKind::Particle => {
                                !plan.particle_resource_names().is_empty()
                                    && plan.particle_resource_names().iter().all(|name| {
                                        match super::super::particle_playback::ParticleAsset::load(
                                            &assets.vfs_rc(),
                                            name,
                                        ) {
                                            Ok(asset) => asset.texture_names.iter().all(|tex| {
                                                match super::super::quad_material::QuadTextureResource::load(
                                                    &assets.vfs_rc(),
                                                    tex,
                                                ) {
                                                    Ok(_) => true,
                                                    Err(err) => {
                                                        if particle_err.is_none() {
                                                            particle_err = Some(format!(
                                                                "id={id} par={name} tex={tex}: {err}"
                                                            ));
                                                        }
                                                        false
                                                    }
                                                }
                                            }),
                                            Err(err) => {
                                                if particle_err.is_none() {
                                                    particle_err =
                                                        Some(format!("id={id} par={name}: {err}"));
                                                }
                                                false
                                            }
                                        }
                                    })
                            }
                            _ => true,
                        };
                        if assets_exist {
                            probe_effects.push((target_kind, id));
                        }
                    }
                }
            }
            Err(EffectWorldError::Playback(PlaybackError::UnsupportedKind)) => unsupported += 1,
            Err(error) => {
                panic!("shipped PAL3A effect group {id} failed preflight unexpectedly: {error:?}")
            }
        }
    }
    assert!(
        supported > 0 && probe_effects.len() == 4,
        "shipped PAL3A catalog must prepare Quad, Particle, Cylinder, and Model effects (supported={supported}, unsupported={unsupported}, found={probe_effects:?}, particle_err={particle_err:?})"
    );
    assert_eq!(
        unsupported, 0,
        "shipped PAL3A effect kinds must not be silently skipped"
    );

    let data = assets.stats_data();
    let enemy_id = (1000u32..10000)
        .find(|&id| {
            data.combat_role(id).is_some_and(|role| {
                role.kind == 2 && !role.model.is_empty() && role.attributes[0] > 0
            })
        })
        .expect("authored PAL3A combat enemy must exist");
    let enemy_role = data.combat_role(enemy_id).unwrap();
    let attrs = crate::openpal3::states::stats::Attributes {
        hp: 2000,
        qi: 100,
        mp: 2000,
        attack: 80,
        defense: 40,
        speed: 20,
        luck: 10,
        elements: [0; 5],
    };
    let resources = crate::openpal3::states::stats::Resources {
        hp: 2000,
        qi: 100,
        mp: 2000,
    };
    let mut party0 = PhysicalActor::new(30, attrs, resources);
    party0.role_id = Some(101);
    party0.formation = 1;
    let mut enemy0 = PhysicalActor::new(enemy_role.level.max(1), attrs, resources);
    enemy0.role_id = Some(enemy_id);
    enemy0.formation = 1;
    let mut actors: [Option<PhysicalActor>; ACTOR_SLOTS] = std::array::from_fn(|_| None);
    actors[0] = Some(party0);
    actors[5] = Some(enemy0);

    let mut battle = BattleState::new(actors, Opening::PartyReady, 1, 0);
    battle.set_game(crate::GameType::PAL3A);
    let mut commands = BattleCommands::new(battle);
    commands.set_running(true);
    let config = ArenaConfig::load(&assets).unwrap();
    let selection = config.select("q01", "q01", 0).unwrap();
    let mut formation = [None; ACTOR_SLOTS];
    formation[0] = Some(1);
    formation[5] = Some(1);
    let mut arena = BattleArena::load(
        &assets,
        &config,
        selection,
        &formation,
        radiance::scene::Camera::new(),
    )
    .unwrap();
    arena
        .add_actor(
            0,
            assets
                .load_role("101", "z03", "pal3a_vfx_party0".into(), true)
                .unwrap(),
        )
        .unwrap();
    arena
        .add_actor(
            5,
            assets
                .load_role(&enemy_role.model, "z03", "pal3a_vfx_enemy5".into(), true)
                .unwrap(),
        )
        .unwrap();
    let mut host =
        BattlePresentationHost::new(arena, commands, EntryCamera::load(&assets).unwrap()).unwrap();
    host.arena.scene.load();
    host.arena.scene.set_active(true);
    host.effects = Some(
        EffectRuntime::new(
            catalog.clone(),
            assets.vfs_rc(),
            assets.component_factory(),
            host.time,
        )
        .unwrap(),
    );

    let mut sink = QuadSink::default();
    let mut total_quad_submissions = 0usize;
    let mut saw_model = false;
    let mut probe_details = Vec::new();
    for &(kind, effect_id) in &probe_effects {
        let model_names = EffectPlan::prepare(&catalog, effect_id)
            .map(|plan| plan.model_resource_names())
            .unwrap_or_default();
        let Some(group) = host
            .effects
            .as_mut()
            .unwrap()
            .spawn_effect_at(effect_id, [0., 0., 0.])
            .unwrap()
        else {
            probe_details.push((kind, effect_id, false, model_names));
            continue;
        };
        probe_details.push((kind, effect_id, true, model_names));
        for _ in 0..300 {
            host.arena.scene.update(1. / 30.);
            let _ = host.advance(1. / 30.).unwrap();
            if host.active_effect_model_count() > 0 {
                saw_model = true;
            }
            total_quad_submissions += host.submit_effect_quads(&mut sink).unwrap();
            if !host.effect_world().unwrap().group_active(group).unwrap() {
                break;
            }
        }
    }
    assert!(
        total_quad_submissions > 0 && saw_model,
        "shipped PAL3A live effects {probe_details:?} must produce GPU quad submissions ({total_quad_submissions}) and mount scene models ({saw_model})"
    );
    let transform = EffectPlan::prepare(&catalog, 164).unwrap();
    assert_eq!(
        transform.sparticle_resource_names(),
        ["effect/spar/ct010.par"]
    );
    assert!(
        transform
            .quad_texture_names()
            .iter()
            .any(|name| name.replace('\\', "/") == "effect/guang9.tga")
    );

    host.commands
        .battle_mut_for_test()
        .set_five_wheel_charges([9; 5]);
    assert!(host.ui.select_source(&host.commands, 0));
    assert!(host.ui.choose_five_wheel_transform(&host.commands));
    host.commands
        .battle_mut_for_test()
        .set_five_wheel_charges([0; 5]);
    let mut report = PresentationHostStep::default();
    host.dispatch_pending_ui_command(&mut report).unwrap();
    assert_eq!(report.wheel_title_event, None);
    assert!(report.effect_audio.is_empty());
    assert_eq!(host.party_lineup_pulse, None);
    assert!(!host.commands.battle().actor(0).unwrap().transformed);

    host.commands
        .battle_mut_for_test()
        .set_five_wheel_charges([9; 5]);
    assert!(host.ui.select_source(&host.commands, 0));
    assert!(host.ui.choose_five_wheel_transform(&host.commands));
    let mut report = PresentationHostStep::default();
    host.dispatch_pending_ui_command(&mut report).unwrap();
    assert_eq!(report.wheel_title_event, None);
    assert_eq!(
        report
            .effect_audio
            .iter()
            .map(|cue| cue.name.as_str())
            .collect::<Vec<_>>(),
        ["wd033"]
    );
    let before = host.arena.actor(0).unwrap();
    let pose = *before.transform().borrow().matrix();
    let burst = host.effects.as_mut().unwrap().ids.resolve(0).unwrap() + 1;
    let burst_active =
        |host: &BattlePresentationHost| host.effect_world().unwrap().group_active(burst).unwrap();
    let start = host.advance(0.).unwrap();
    assert!(start.effect_audio.is_empty() && start.party_transforms.is_empty());
    assert_eq!(host.party_lineup_pulse, None);
    assert_eq!(host.commands.battle().five_wheel_charges(), [9; 5]);
    assert!(host.commands.battle().timeline().paused());

    assert!(host.advance(0.25).unwrap().party_transforms.is_empty());
    assert_eq!(host.party_lineup_pulse, Some(FiveLineupPulse::show(2.0)));
    assert_eq!(host.enemy_lineup_pulse, None);
    assert!(host.advance(0.).unwrap().party_transforms.is_empty());
    assert!(!burst_active(&host));
    assert!(host.advance(0.25).unwrap().party_transforms.is_empty());
    assert!(burst_active(&host));
    assert_eq!(host.commands.battle().five_wheel_charges(), [9; 5]);
    assert!(!host.commands.battle().actor(0).unwrap().transformed);
    assert!(host.advance(0.).unwrap().party_transforms.is_empty());

    let step = host.advance(0.25).unwrap();
    assert_eq!(step.wheel_title_event, Some(WheelTitleEvent::Transform));
    assert_eq!(host.commands.battle().five_wheel_charges(), [0; 5]);
    let swap = step.party_transforms;
    assert_eq!(swap, [(0, "107")]);
    let wolf = assets
        .load_role(swap[0].1, "z1", "wolf".into(), true)
        .unwrap();
    host.apply_party_transform(0, wolf.clone()).unwrap();
    assert_eq!(wolf.transform().borrow().matrix().floats(), pose.floats());
    assert!(!before.visible());
    assert!(wolf.visible());
    assert!(host.actor_playback(0).is_ok(), "wolf must be battle-owned");
    assert_eq!(
        RoleController::get_role_controller(wolf.clone())
            .unwrap()
            .inner::<RoleController>()
            .active_animation_name(),
        "z03"
    );
    assert_eq!(host.enemy_lineup_pulse, None);

    let rendered_transform = (0..120).any(|_| {
        host.advance(1. / 60.).unwrap();
        sink.batches.clear();
        host.submit_effect_quads(&mut sink).unwrap();
        sink.batches.iter().flatten().any(|draw| {
            draw.material().textures().iter().any(|texture| {
                texture
                    .name()
                    .to_ascii_lowercase()
                    .contains("/effect/guang9.")
            })
        })
    });
    assert!(
        rendered_transform,
        "the accepted transform must draw retail effect 164"
    );
    let party_quads = host.arena.five_lineup_quads().map(Option::unwrap);
    assert!(party_quads.iter().all(|quad| quad.visible()));
    assert!(!host.arena.enemy_five_lineup_quad().unwrap().visible());

    let remaining = match host.party_lineup_pulse.unwrap() {
        FiveLineupPulse::Show { elapsed, .. } => 2.0 - elapsed,
        _ => panic!("transform must leave the party array pulsing"),
    };
    host.ui.cancel();
    host.advance(f64::from(remaining) + 0.001).unwrap();
    host.advance(0.).unwrap();
    assert_eq!(host.party_lineup_pulse, None);
    assert!(party_quads.iter().all(|quad| !quad.visible()));
    assert!(host.wheel_transform_group.is_none());
    assert!(host.actor_tasks[0].owner().is_none());

    host.commands.battle_mut().revert_wolf_transform(0);
    let revert = host.advance(0.).unwrap().party_transforms;
    assert_eq!(revert, [(0, "101")]);
    let human = assets
        .load_role(revert[0].1, "z1", "human".into(), true)
        .unwrap();
    host.apply_party_transform(0, human.clone()).unwrap();
    assert!(!wolf.visible());
    assert!(human.visible());
    assert!(host.actor_playback(0).is_ok(), "human must be battle-owned");
    assert_eq!(human.transform().borrow().matrix().floats(), pose.floats());

    // Interrupted ownership suppresses work; forcing task completion does not revoke it.
    for (lose_before_burst, force_end) in [(true, false), (false, false), (false, true)] {
        host.ui.cancel();
        host.commands.battle_mut().set_five_wheel_charges([9; 5]);
        assert!(host.ui.select_source(&host.commands, 0));
        assert!(host.ui.choose_five_wheel_transform(&host.commands));
        assert!(host.actor_tasks[0].acquire(9000, true));
        let mut report = PresentationHostStep::default();
        host.dispatch_pending_ui_command(&mut report).unwrap();
        assert!(report.effect_audio.is_empty() && host.wheel_transform_group.is_none());
        host.actor_tasks[0].release(9000).unwrap();
        let report = host.advance(0.).unwrap();
        assert_eq!(
            report
                .effect_audio
                .iter()
                .map(|cue| cue.name.as_str())
                .collect::<Vec<_>>(),
            ["wd033"]
        );
        let group = host.wheel_transform_group.unwrap();
        let owner = u64::from(group.generation);
        let burst = host.effects.as_mut().unwrap().ids.resolve(0).unwrap() + 1;
        assert!(host.advance(0.25).unwrap().party_transforms.is_empty());
        if lose_before_burst {
            host.actor_tasks[0].release(owner).unwrap();
        }
        assert!(host.advance(0.25).unwrap().party_transforms.is_empty());
        assert_eq!(
            host.effect_world().unwrap().group_active(burst).unwrap(),
            !lose_before_burst
        );
        if force_end {
            host.actor_tasks[0]
                .push(
                    owner,
                    ActorTaskMode::Append,
                    Phase::Protect(ProtectStep::Pose(None)),
                )
                .unwrap();
            assert!(host.groups.cancel(group));
        } else if !lose_before_burst {
            host.actor_tasks[0].release(owner).unwrap();
        }
        let step = host.advance(0.25).unwrap();
        assert!(step.party_transforms.is_empty());
        assert!(step.wheel_title_event.is_none());
        assert_eq!(host.commands.battle().five_wheel_charges(), [9; 5]);
        assert!(
            !host
                .effect_world()
                .unwrap()
                .group_active(burst + 1)
                .unwrap()
        );
        if force_end {
            assert_eq!(host.actor_tasks[0].owner(), Some((owner, true)));
            assert!(host.party_lineup_pulse.is_none());
            assert!(host.commands.battle().timeline().paused());
            host.actor_tasks[0].clear(owner).unwrap();
            let step = host.advance(0.25).unwrap();
            assert_eq!(step.party_transforms, [(0, "107")]);
            assert_eq!(step.wheel_title_event, Some(WheelTitleEvent::Transform));
            assert_eq!(host.commands.battle().five_wheel_charges(), [0; 5]);
            host.commands.battle_mut().revert_wolf_transform(0);
            assert_eq!(host.advance(0.).unwrap().party_transforms, [(0, "101")]);
        } else {
            assert!(host.advance(2.).unwrap().party_transforms.is_empty());
            assert_eq!(host.commands.battle().five_wheel_charges(), [9; 5]);
        }
        host.advance(0.).unwrap();
        assert!(host.wheel_transform_group.is_none());
        assert!(host.actor_tasks[0].owner().is_none());
    }

    for (charge_at_dispatch, expected) in [(0, None), (9, Some(WheelTitleEvent::Petal))] {
        host.commands.battle_mut().set_five_wheel_charges([9; 5]);
        assert!(host.ui.select_source(&host.commands, 0));
        assert!(host.ui.choose_five_wheel_petal(&host.commands, 0));
        host.commands
            .battle_mut()
            .set_five_wheel_charges([charge_at_dispatch, 9, 9, 9, 9]);
        let mut report = PresentationHostStep::default();
        host.dispatch_pending_ui_command(&mut report).unwrap();
        assert_eq!(report.wheel_title_event, expected);
        assert!(
            report
                .effect_audio
                .iter()
                .map(|cue| cue.name.as_str())
                .eq(expected.map(|_| "wd034"))
        );
    }

    // Test the live summon-install callback, not just direct group playback.
    let make_effects = || {
        EffectRuntime::new(
            catalog.clone(),
            assets.vfs_rc(),
            assets.component_factory(),
            host.time,
        )
        .unwrap()
    };
    let mut expected = make_effects();
    host.effects = Some(make_effects());
    let model = &data.combat_role(7364).unwrap().model;
    let replacement = assets.load_role(model, "z1", model.clone(), true).unwrap();
    host.apply_boss_transform(5, 7364, &data, replacement)
        .unwrap();
    for (slot, role_id) in [(6, 7364), (7, 7365)] {
        let model = &data.combat_role(role_id).unwrap().model;
        let entity = assets.load_role(model, "z1", model.clone(), true).unwrap();
        host.install_summoned_enemy(slot, model.clone(), entity.clone())
            .unwrap();
        let pos = entity.transform().borrow().position();
        assert_ne!([pos.x, pos.y, pos.z], [0.; 3]);
        expected
            .spawn_effect_at(321, [-pos.x, pos.y, -pos.z])
            .unwrap()
            .unwrap();
    }

    let camera = host.arena.scene.camera();
    let mut expected_sink = QuadSink::default();
    sink.batches.clear();
    for frame in 1..=60 {
        let now = host.time + frame as f32 / 60.;
        expected.world.advance_to(now).unwrap();
        host.effects
            .as_mut()
            .unwrap()
            .world
            .advance_to(now)
            .unwrap();
        if expected
            .submit_scene_quads(&mut expected_sink, &camera)
            .unwrap()
            > 0
        {
            host.effects
                .as_mut()
                .unwrap()
                .submit_scene_quads(&mut sink, &camera)
                .unwrap();
            break;
        }
    }
    let expected_draws: Vec<_> = expected_sink.batches.iter().flatten().collect();
    assert_eq!(
        expected_draws.len(),
        16,
        "eight shipped smoke layers per clone"
    );
    assert!(expected_draws.iter().all(|draw| {
        draw.material().textures()[0]
            .name()
            .to_ascii_lowercase()
            .contains("/effect/yanwu6.")
    }));
    let actual_draws: Vec<_> = sink.batches.iter().flatten().collect();
    assert_eq!(
        actual_draws.len(),
        expected_draws.len(),
        "summon smoke packets (no smoke for boss replacements)"
    );
    for (actual, expected) in actual_draws.into_iter().zip(expected_draws) {
        assert_eq!(
            actual.material().textures()[0].name(),
            expected.material().textures()[0].name()
        );
        assert_eq!(actual.vertices().data(), expected.vertices().data());
    }
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires PAL3A_ASSET_PATH"]
fn shipped_pal3a_variance_clips_have_no_authored_work_marker() {
    use mini_fs::StoreExt;

    let assets = AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    );
    for model in ["101", "107"] {
        let mut clip = assets.vfs().open(&assets.mv3_path(model, "z20")).unwrap();
        let mv3 = fileformats::mv3::read_mv3(&mut clip).unwrap();
        assert!(mv3.action_desc.is_empty(), "{model}/z20");
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; no GPU"]
fn shipped_battle_presentation_host_applies_live_effect_camera() {
    use super::super::effect_world::EffectPlan;
    use fileformats::pal3::effect::EffectKind;

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let mut host = casting_host(assets.clone(), 5);
    host.arena.scene.load();
    host.arena.scene.set_active(true);

    let catalog = assets.combat_effect_catalog();
    let camera_effect_id = (1..1024i32)
        .find(|&id| {
            let Some(effect) = catalog.effect(id) else {
                return false;
            };
            EffectPlan::prepare(&catalog, id).is_ok()
                && effect.objects.iter().any(|object| {
                    catalog
                        .template(object.template_id)
                        .is_some_and(|template| template.kind == EffectKind::Camera)
                        && object
                            .tracks
                            .iter()
                            .any(|track| f32::from_bits(track.words[0]) > 0.0)
                })
        })
        .expect("shipped PAL3 catalog must contain a supported EffectKind::Camera effect with cam_id > 0");

    let initial_pos = host.arena.scene.camera().transform().position();
    let group = host
        .effects
        .as_mut()
        .unwrap()
        .spawn_effect_at(camera_effect_id, [0., 0., 0.])
        .unwrap()
        .expect("camera effect must spawn");

    let mut camera_moved = false;
    for _ in 0..300 {
        let _ = host.advance(1. / 30.).unwrap();
        let current = host.arena.scene.camera().transform().position();
        if (current.x - initial_pos.x).abs() > 1e-3
            || (current.y - initial_pos.y).abs() > 1e-3
            || (current.z - initial_pos.z).abs() > 1e-3
        {
            camera_moved = true;
        }
        if !host.effect_world().unwrap().group_active(group).unwrap()
            && !host.effect_camera.active()
        {
            break;
        }
    }
    assert!(
        camera_moved,
        "shipped CEffCamera effect {camera_effect_id} must move the live battle camera"
    );
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; no GPU"]
fn shipped_battle_presentation_host_applies_live_effect_action() {
    use super::super::effect_world::EffectPlan;
    use fileformats::pal3::effect::EffectKind;

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let mut host = casting_host(assets.clone(), 5);
    host.arena.scene.load();
    host.arena.scene.set_active(true);

    let catalog = assets.combat_effect_catalog();
    let (action_effect_id, target_slot) = (1..1024i32)
        .find_map(|id| {
            let effect = catalog.effect(id)?;
            EffectPlan::prepare(&catalog, id).ok()?;
            for object in &effect.objects {
                if !catalog
                    .template(object.template_id)
                    .is_some_and(|template| template.kind == EffectKind::Action)
                {
                    continue;
                }
                for track in &object.tracks {
                    let slot = f32::from_bits(track.words[21]).round() as i32;
                    let valid_slot = usize::try_from(slot).ok().filter(|&s| host.arena.actor(s).is_some());
                    let has_motion_or_anim = f32::from_bits(track.words[0]).round() as i32 > 0
                        || f32::from_bits(track.words[1]).abs() > 1e-3
                        || f32::from_bits(track.words[2]).abs() > 1e-3
                        || f32::from_bits(track.words[3]).abs() > 1e-3
                        || f32::from_bits(track.words[14]).abs() > 1e-3
                        || f32::from_bits(track.words[17]) > 0.0;
                    if let Some(s) = valid_slot
                        && has_motion_or_anim
                    {
                        return Some((id, s));
                    }
                }
            }
            None
        })
        .expect("shipped PAL3 catalog must contain a supported EffectKind::Action effect targeting a live actor slot");

    let entity = host.arena.actor(target_slot).unwrap();
    let initial_pos = entity.transform().borrow().position();
    let initial_alpha = RoleController::get_role_controller(entity.clone())
        .and_then(|c| c.inner::<RoleController>().model_alpha());
    let group = host
        .effects
        .as_mut()
        .unwrap()
        .spawn_effect_at(action_effect_id, [0., 0., 0.])
        .unwrap()
        .expect("action effect must spawn");

    let mut actor_changed = false;
    for _ in 0..300 {
        let _ = host.advance(1. / 30.).unwrap();
        let current_pos = entity.transform().borrow().position();
        let current_alpha = RoleController::get_role_controller(entity.clone())
            .and_then(|c| c.inner::<RoleController>().model_alpha());
        if (current_pos.x - initial_pos.x).abs() > 1e-3
            || (current_pos.y - initial_pos.y).abs() > 1e-3
            || (current_pos.z - initial_pos.z).abs() > 1e-3
            || current_alpha != initial_alpha
        {
            actor_changed = true;
        }
        if !host.effect_world().unwrap().group_active(group).unwrap() {
            break;
        }
    }
    assert!(
        actor_changed,
        "shipped CEffAction effect {action_effect_id} must mutate live actor slot {target_slot}"
    );
    host.arena.scene.unload();
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; no GPU"]
fn shipped_battle_presentation_host_emits_live_effect_bink_cues() {
    use super::super::effect_world::EffectPlan;
    use fileformats::pal3::effect::EffectKind;

    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let mut host = casting_host(assets.clone(), 5);
    host.arena.scene.load();
    host.arena.scene.set_active(true);

    let catalog = assets.combat_effect_catalog();
    let bink_effect_id = (1..1024i32)
        .find(|&id| {
            let Some(effect) = catalog.effect(id) else {
                return false;
            };
            EffectPlan::prepare(&catalog, id).is_ok()
                && effect.objects.iter().any(|object| {
                    catalog
                        .template(object.template_id)
                        .is_some_and(|template| template.kind == EffectKind::Bink)
                        && object
                            .tracks
                            .iter()
                            .any(|track| f32::from_bits(track.words[0]) != 0.0)
                })
        })
        .expect("shipped PAL3 catalog must contain a supported EffectKind::Bink effect with bink_id != 0");

    let group = host
        .effects
        .as_mut()
        .unwrap()
        .spawn_effect_at(bink_effect_id, [0., 0., 0.])
        .unwrap()
        .expect("bink effect must spawn");

    let mut cues = Vec::new();
    for _ in 0..300 {
        let _ = host.advance(1. / 30.).unwrap();
        cues.extend(host.take_effect_bink_cues());
        if !host.effect_world().unwrap().group_active(group).unwrap() {
            break;
        }
    }
    assert!(
        !cues.is_empty() && cues.iter().all(|cue| cue.path.ends_with(".bik")),
        "shipped CEffBink effect {bink_effect_id} must emit a .bik cue (got {cues:?})"
    );
    host.arena.scene.unload();
}

#[test]
fn action_banners_match_native_durations_suppression_and_side_independence() {
    use super::super::spell_name::BannerCaption;
    use fileformats::pal3::camera::CameraTrack;

    let make_track = |suppress: bool| {
        let mut flags = [0u8; 16];
        flags[0] = 1;
        flags[1] = 1;
        flags[4] = 1;
        flags[12] = u8::from(suppress);
        CameraTrack {
            duration: 1.0,
            start: [0., 100., 200., 0., 0., 0.],
            end: [0., 100., 200., 0., 0., 0.],
            flags,
            acceleration: [0.; 4],
        }
    };

    let actors = std::array::from_fn(|_| None);
    let commands = BattleCommands::new(BattleState::new(actors, Opening::PartyReady, 1, 0));
    let mut host = BattlePresentationHost::new(
        BattleArena::empty_for_test(),
        commands,
        EntryCamera::new(make_track(false)).unwrap(),
    )
    .unwrap();

    // Concurrent party Skill (`0x4fd880`, 1.0s, suppressible) and enemy Item (`0x4fda10`, 1.5s, unsuppressed)
    // do not clobber each other, and neither activates `flee_banner_active()`.
    host.show_action_banner(0, "倾国银弹波".to_string(), 10.0, 1.0, true, false);
    host.show_action_banner(5, "止血草".to_string(), 10.0, 1.5, false, false);
    assert!(!host.flee_banner_active());
    assert_eq!(
        host.ui.visible_banner_captions(),
        [
            Some(BannerCaption::Text("倾国银弹波".to_string())),
            Some(BannerCaption::Text("止血草".to_string())),
        ]
    );

    // At t=11.01s (>1.0s), party skill banner expires while enemy item banner (1.5s) remains visible.
    host.advance_action_banners(11.01);
    assert_eq!(
        host.ui.visible_banner_captions(),
        [None, Some(BannerCaption::Text("止血草".to_string()))]
    );

    // At t=11.51s (>1.5s), enemy item banner expires.
    host.advance_action_banners(11.51);
    assert_eq!(host.ui.visible_banner_captions(), [None, None]);

    // Flee banner (`0x5024d0`, 3.0s, suppressible) activates `flee_banner_active()` until t>15.0s.
    host.show_action_banner(0, "逃跑失败".to_string(), 12.0, 3.0, true, true);
    assert!(host.flee_banner_active());
    host.advance_action_banners(14.9);
    assert!(host.flee_banner_active());
    assert_eq!(
        host.ui.visible_banner_captions(),
        [Some(BannerCaption::Text("逃跑失败".to_string())), None]
    );

    // Turning on `spell_names_suppressed()` hides `0x4fd880`/`0x5024d0` banners immediately,
    // while `0x4fda10` Item banners stay visible.
    host.entry = EntryCamera::new(make_track(true)).unwrap();
    host.entry
        .update_camera(&mut host.arena.scene.camera_mut(), 14.95)
        .unwrap();
    assert!(host.spell_names_suppressed());
    host.show_action_banner(5, "行军丹".to_string(), 14.95, 1.5, false, false);
    host.advance_action_banners(14.96);
    assert!(!host.flee_banner_active());
    assert_eq!(
        host.ui.visible_banner_captions(),
        [None, Some(BannerCaption::Text("行军丹".to_string()))]
    );
}

#[test]
fn sneak_attack_opening_spawns_3s_suppressed_banner_and_skips_enemy_lineup_pulse() {
    use super::super::spell_name::BannerCaption;
    use fileformats::pal3::camera::CameraTrack;

    let make_track = || {
        let mut flags = [0u8; 16];
        flags[0] = 1;
        flags[1] = 1;
        flags[4] = 1;
        CameraTrack {
            duration: 1.0,
            start: [0., 100., 200., 0., 0., 0.],
            end: [0., 100., 200., 0., 0., 0.],
            flags,
            acceleration: [0.; 4],
        }
    };

    let make_actors = || std::array::from_fn(|_| None);

    // PartyReady (WeSneakAttackEnemy): keeps 4.0s lineup pulses, spawns 3.0s party banner.
    let mut host = BattlePresentationHost::new(
        BattleArena::empty_for_test(),
        BattleCommands::new(BattleState::new(make_actors(), Opening::PartyReady, 1, 0)),
        EntryCamera::new(make_track()).unwrap(),
    )
    .unwrap();
    assert!(host.party_lineup_pulse.is_some());
    assert!(host.enemy_lineup_pulse.is_some());
    host.advance_entry_frame(1.0, PresentationHostStep::default())
        .unwrap();
    assert_eq!(
        host.ui.visible_banner_captions(),
        [Some(BannerCaption::Text("我方偷袭敌方".to_string())), None]
    );
    host.advance_action_banners(3.9);
    assert_eq!(
        host.ui.visible_banner_captions(),
        [Some(BannerCaption::Text("我方偷袭敌方".to_string())), None]
    );
    host.advance_action_banners(4.01);
    assert_eq!(host.ui.visible_banner_captions(), [None, None]);

    // EnemiesReady (EnemySneakAttackUs): skips 4.0s lineup pulses (PAL3 0x513ed9..0x513ef1),
    // spawns 3.0s enemy banner.
    let mut enemy_host = BattlePresentationHost::new(
        BattleArena::empty_for_test(),
        BattleCommands::new(BattleState::new(make_actors(), Opening::EnemiesReady, 1, 0)),
        EntryCamera::new(make_track()).unwrap(),
    )
    .unwrap();
    assert!(enemy_host.party_lineup_pulse.is_none());
    assert!(enemy_host.enemy_lineup_pulse.is_none());
    enemy_host
        .advance_entry_frame(2.0, PresentationHostStep::default())
        .unwrap();
    assert_eq!(
        enemy_host.ui.visible_banner_captions(),
        [None, Some(BannerCaption::Text("敌方偷袭我方".to_string()))]
    );
    enemy_host.advance_action_banners(5.01);
    assert_eq!(enemy_host.ui.visible_banner_captions(), [None, None]);

    // Normal opening: no sneak-attack banner, lineup pulses remain active.
    let mut normal_host = BattlePresentationHost::new(
        BattleArena::empty_for_test(),
        BattleCommands::new(BattleState::new(make_actors(), Opening::Normal, 1, 0)),
        EntryCamera::new(make_track()).unwrap(),
    )
    .unwrap();
    assert!(normal_host.party_lineup_pulse.is_some());
    normal_host
        .advance_entry_frame(1.0, PresentationHostStep::default())
        .unwrap();
    assert_eq!(normal_host.ui.visible_banner_captions(), [None, None]);
}
