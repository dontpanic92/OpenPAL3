use super::*;
use crate::openpal3::{
    asset_manager::AssetManager,
    combat::{
        encounters::EncounterApproach,
        lifecycle::{BattleSettings, LifecycleError, StoryBattleLifecycle},
    },
    scene::{RoleController, encounter_owner_fixture, mechanism_tests::UnusedFactory},
    states::{persistent_state::PersistentState, stats::Resource},
};
use radiance::{
    audio::{
        AudioCustomDecoderSource, AudioEngine, AudioMemorySource, AudioSource, AudioSourceState,
        Codec,
    },
    scene::DefaultSceneManager,
};
use std::cell::RefCell;
use std::sync::{Arc, Mutex};

fn ui_frame<R>(manager: &UiManager, body: impl FnOnce(&UiManager) -> R) -> R {
    let mut result = None;
    let frame = manager.update(1. / 60., |_| result = Some(body(manager)));
    drop(frame);
    result.unwrap()
}

struct SilentAudio;
type RecordedTracks = Arc<Mutex<Vec<Vec<u8>>>>;
struct RecordingAudio(RecordedTracks);
struct SilentSource(Option<(RecordedTracks, Vec<u8>)>);

fn adventure_pose(
    entity: &ComRc<radiance::comdef::IEntity>,
) -> (
    crate::openpal3::scene::SavedSceneRole,
    [[f32; 4]; 4],
    String,
    u64,
) {
    use radiance::comdef::IEntityExt;

    let controller = RoleController::get_role_controller(entity.clone()).unwrap();
    let role = controller.inner::<RoleController>();
    (
        role.capture_native_role_state(),
        *entity.transform().borrow().matrix().floats(),
        role.active_animation_name(),
        role.playback_id(),
    )
}

impl AudioEngine for SilentAudio {
    fn create_source(&self) -> Box<dyn AudioMemorySource> {
        Box::new(SilentSource(None))
    }
    fn create_custom_decoder_source(&self) -> Box<dyn AudioCustomDecoderSource> {
        unreachable!()
    }
}

impl AudioEngine for RecordingAudio {
    fn create_source(&self) -> Box<dyn AudioMemorySource> {
        Box::new(SilentSource(Some((self.0.clone(), Vec::new()))))
    }
    fn create_custom_decoder_source(&self) -> Box<dyn AudioCustomDecoderSource> {
        unreachable!()
    }
}

impl AudioSource for SilentSource {
    fn update(&mut self) {}
    fn play(&mut self, _: bool) {
        if let Some((recorded, data)) = &self.0 {
            recorded.lock().unwrap().push(data.clone());
        }
    }
    fn restart(&mut self) {}
    fn pause(&mut self) {}
    fn resume(&mut self) {}
    fn stop(&mut self) {}
    fn state(&self) -> AudioSourceState {
        AudioSourceState::Stopped
    }
}

impl AudioMemorySource for SilentSource {
    fn set_data(&mut self, data: Vec<u8>, _: Codec) {
        if let Some((_, stored)) = &mut self.0 {
            *stored = data;
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn debug_skip_settles_scripted_battles_without_loading_an_arena() {
    let scenes: ComRc<ISceneManager> = ComRc::from_object(DefaultSceneManager::new());
    let ui_manager = crate::test_imgui::ui_manager();
    let context = ui_manager.imgui_context();
    context.context_mut().set_ini_filename(None);
    context.context_mut().io_mut().display_size = [800., 600.];
    context.context_mut().fonts().build_rgba32_texture();
    for (game, path, enemy) in [
        (crate::GameType::PAL3, "PAL3_ASSET_PATH", 7301),
        (crate::GameType::PAL3A, "PAL3A_ASSET_PATH", 719),
    ] {
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(UnusedFactory),
            Rc::new(packfs::init_virtual_fs(std::env::var(path).unwrap(), None)),
            game,
        ));
        let mut state = GlobalState::new(
            assets,
            Rc::new(SilentAudio),
            Rc::new(RefCell::new(PersistentState::new(game.app_name().into()))),
        );
        *state.debug_skip_combat_mut() = true;
        state.set_adv_input_enabled(true);
        let mut trial = StoryBattleTrial::default();
        let enemies = [enemy, 0, 0, 0, 0, 0];
        let experience = |state: &GlobalState| {
            state
                .persistent_state()
                .stats()
                .character(0)
                .unwrap()
                .experience()
        };
        let before = experience(&state);
        state.request_story_battle(enemies).unwrap();
        let frame = ui_manager.update(1. / 60., |_| {
            assert!(trial.update(&mut state, &scenes, &ui_manager, 0.));
            assert!(!trial.update(&mut state, &scenes, &ui_manager, 0.));
        });
        drop(frame);
        context.context_mut().render();
        assert!(scenes.scene().is_none());
        assert_eq!(state.story_battle().script_result(), Some(true));
        assert!(state.adv_input_enabled());
        let won = experience(&state);
        assert!(won > before, "{game:?}: victory must grant EXP");

        state
            .story_battle_mut()
            .configure(BattleSettings {
                must_fail: true,
                game_over_enabled: false,
                ..BattleSettings::default()
            })
            .unwrap();
        state
            .request_story_battle_with_music(enemies, "P31".into())
            .unwrap();
        assert!(ui_frame(&ui_manager, |manager| trial
            .update(&mut state, &scenes, manager, 0.)));
        context.context_mut().render();
        assert!(!trial.is_game_over());
        assert_eq!(state.story_battle().script_result(), Some(false));
        assert!(state.adv_input_enabled());
        assert_eq!(experience(&state), won, "defeat must not grant EXP");
        assert_eq!(state.story_battle().settings(), BattleSettings::default());
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_ENCOUNTER_RETURN_ORACLE; controlled settlement"]
fn original_battle_owner_host_handoffs_match_without_retiring_on_failed_requests_or_commits() {
    let vfs = Rc::new(packfs::init_virtual_fs(
        std::env::var("PAL3_ASSET_PATH").unwrap(),
        None,
    ));
    let assets = Rc::new(AssetManager::new(Rc::new(UnusedFactory), vfs.clone()));
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_ENCOUNTER_RETURN_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    let cases = native["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 72);
    for (index, case) in cases.iter().enumerate() {
        let mut state = GlobalState::new(
            assets.clone(),
            Rc::new(SilentAudio),
            Rc::new(RefCell::new(PersistentState::new("OpenPAL3".into()))),
        );
        let enemies = [7301, 0, 0, 0, 0, 0];
        let stale = state.request_story_battle(enemies).unwrap();
        state.story_battle_mut().begin(stale).unwrap();
        state
            .story_battle_mut()
            .finish_presentation(stale, BattleOutcome::Victory)
            .unwrap();
        state
            .story_battle_mut()
            .settle(stale, || Ok::<_, ()>(()))
            .unwrap();
        state.take_battle_return(stale).unwrap();

        let (source, roles) = encounter_owner_fixture(crate::GameType::PAL3);
        let presence = case["presence"].as_u64().unwrap() as u32;
        for (_, role) in &roles {
            role.inner::<RoleController>().set_native_presence(presence);
        }
        let restore_input = index % 2 == 0;
        state.set_adv_input_enabled(restore_input);
        assert_eq!(
            state.request_battle([-1, 0, 0, 0, 0, 0], source.capture_encounter_owner(2)),
            Err(LifecycleError::InvalidEnemy)
        );
        assert_eq!(state.adv_input_enabled(), restore_input);
        state
            .story_battle_mut()
            .configure(BattleSettings {
                game_over_enabled: case["game_over_enabled"].as_bool().unwrap(),
                ..Default::default()
            })
            .unwrap();
        let owner = match case["owner_kind"].as_str().unwrap() {
            "enemy" => source.capture_encounter_owner(1),
            "other" => source.capture_encounter_owner(2),
            "none" => None,
            _ => panic!("Unknown supplied owner"),
        };
        let id = state.request_battle(enemies, owner).unwrap();
        assert!(!state.adv_input_enabled());
        assert_eq!(
            state.request_battle(enemies, source.capture_encounter_owner(2)),
            Err(LifecycleError::Busy)
        );
        assert_eq!(
            state.take_battle_return(stale),
            Err(LifecycleError::UnknownBattle)
        );
        state.story_battle_mut().begin(id).unwrap();
        let outcome = match case["result"].as_u64().unwrap() {
            2 => BattleOutcome::Victory,
            3 => BattleOutcome::Defeat,
            4 => BattleOutcome::Other,
            _ => panic!("Unverified battle result"),
        };
        state
            .story_battle_mut()
            .finish_presentation(id, outcome)
            .unwrap();
        assert!(
            state
                .story_battle_mut()
                .settle(id, || Err("failed commit"))
                .is_err()
        );
        assert_eq!(
            state.take_battle_return(id),
            Err(LifecycleError::WrongPhase)
        );
        // Result4 still uses a controlled commit, not admitted escape settlement.
        let action = state
            .story_battle_mut()
            .settle(id, || Ok::<_, ()>(()))
            .unwrap();
        for (_, role) in &roles {
            assert_eq!(role.inner::<RoleController>().presence(), presence);
        }
        assert_eq!(state.take_battle_return(id).unwrap(), Some(action));
        let game_over = case["game_over"].as_bool().unwrap();
        assert_eq!(action == BattleReturn::GameOver, game_over);
        assert_eq!(state.adv_input_enabled(), restore_input && !game_over);
        for ((entity, role), native_slot) in roles.iter().zip([0, 2, 1]) {
            let expected = case["after"][native_slot].as_u64().unwrap() as u32;
            assert_eq!(
                role.inner::<RoleController>().presence(),
                expected,
                "case {index}, native owner {native_slot}"
            );
            assert_eq!(entity.visible(), expected != 0);
        }
        if game_over {
            assert_eq!(state.take_battle_return(id).unwrap(), None);
        } else {
            for (_, role) in &roles {
                role.inner::<RoleController>().set_active(true);
            }
            let next = state.request_story_battle(enemies).unwrap();
            assert_eq!(
                state.take_battle_return(id),
                Err(LifecycleError::UnknownBattle)
            );
            state.story_battle_mut().begin(next).unwrap();
            state
                .story_battle_mut()
                .finish_presentation(next, BattleOutcome::Victory)
                .unwrap();
            state
                .story_battle_mut()
                .settle(next, || Ok::<_, ()>(()))
                .unwrap();
            state.take_battle_return(next).unwrap();
            assert!(
                roles
                    .iter()
                    .all(|(_, role)| role.inner::<RoleController>().is_active())
            );
        }
    }
}

#[test]
fn pal3a_captured_encounter_owner_settles_and_restores_input() {
    struct Fixture(std::path::PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.0.join("music.txt"));
            let _ = std::fs::remove_dir(&self.0);
        }
    }
    let fixture =
        Fixture(std::env::temp_dir().join(format!("yaobow-pal3a-owner-{}", std::process::id(),)));
    std::fs::create_dir(&fixture.0).unwrap();
    std::fs::write(fixture.0.join("music.txt"), "").unwrap();
    let vfs = mini_fs::MiniFs::new(true).mount(
        "/basedata/basedata/datascript",
        mini_fs::LocalFs::new(&fixture.0),
    );
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(vfs),
        crate::GameType::PAL3A,
    ));
    let mut state = GlobalState::new(
        assets,
        Rc::new(SilentAudio),
        Rc::new(RefCell::new(PersistentState::new("OpenPAL3A".into()))),
    );
    let (source, roles) = encounter_owner_fixture(crate::GameType::PAL3A);
    let id = state
        .request_battle(
            [7301, 0, 0, 0, 0, 0],
            Some(source.capture_encounter_owner(1).unwrap()),
        )
        .unwrap();
    assert!(!state.adv_input_enabled());
    assert!(roles[0].1.inner::<RoleController>().is_active());
    state.story_battle_mut().begin(id).unwrap();
    state
        .story_battle_mut()
        .finish_presentation(id, BattleOutcome::Victory)
        .unwrap();
    state
        .story_battle_mut()
        .settle(id, || Ok::<_, ()>(()))
        .unwrap();
    assert_eq!(
        state.take_battle_return(id).unwrap(),
        Some(BattleReturn::ContinueStory {
            restore_input: true
        })
    );
    assert!(!roles[0].1.inner::<RoleController>().is_active());
    assert!(roles[1].1.inner::<RoleController>().is_active());
    assert!(state.adv_input_enabled());
    assert!(!state.story_battle().suspended());
}

#[test]
#[ignore = "requires original assets via PAL3_ASSET_PATH; CPU scenes, not GPU rendering"]
fn shipped_trial_fights_settles_once_and_restores_the_original_scene() {
    run_trials(false, false);
}

#[test]
#[ignore = "requires original assets via PAL3_ASSET_PATH; CPU scenes, not GPU rendering"]
fn shipped_native_result_groups_preserve_paused_battle_and_settle_once_on_completion() {
    run_trials(true, false);
}

#[test]
#[ignore = "requires original assets via PAL3_ASSET_PATH; CPU scenes, not GPU rendering"]
fn shipped_native_defeat_releases_arena_with_or_without_story_resume() {
    run_trials(true, true);
}

fn run_trials(native_ui: bool, defeat_only: bool) {
    let assets = Rc::new(AssetManager::new(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let data = assets.stats_data();
    let persistent = PersistentState::new("OpenPAL3".into());
    let initial_stats = persistent.stats().clone();
    let persistent = Rc::new(RefCell::new(persistent));
    let mut state = GlobalState::new(assets.clone(), Rc::new(SilentAudio), persistent.clone());
    let scenes: ComRc<ISceneManager> = ComRc::from_object(DefaultSceneManager::new());
    let adventure = assets.load_scn("q01", "x");
    scenes.push_scene(adventure.clone());
    adventure.set_active(true);
    let original_camera = adventure.camera().transform().position();

    let ui_manager = crate::test_imgui::ui_manager();
    let context = ui_manager.imgui_context();
    context.context_mut().set_ini_filename(None);
    context.context_mut().io_mut().display_size = [800., 600.];
    context.context_mut().fonts().build_rgba32_texture();

    struct Textures;
    impl radiance_scripting::TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let skin = native_ui.then(|| {
        let cache = radiance_scripting::services::texture_cache::ImguiTextureCache::new(Rc::new(
            UnusedFactory,
        ));
        Rc::new(
            super::super::ui_skin::BattleUiSkin::load(
                &assets,
                &radiance_scripting::services::sprite::SpriteUploader::new(&cache),
                Rc::new(RefCell::new(Textures)),
            )
            .unwrap(),
        )
    });

    // An unknown authored role must fail setup and leave the adventure intact.
    let mut rejected = StoryBattleLifecycle::default();
    rejected.request([99999, 0, 0, 0, 0, 0], true).unwrap();
    let error = ui_frame(&ui_manager, |manager| {
        ActiveTrial::prepare(&mut state, &scenes, manager, rejected.current().unwrap())
    })
    .err()
    .expect("Unsupported special boss must not enter trial execution");
    context.context_mut().render();
    assert!(
        error.to_string().to_lowercase().contains("unsupported"),
        "{error:#}"
    );
    assert!(adventure.is_active());
    assert!(std::ptr::eq(&*scenes.scene().unwrap(), &*adventure));
    for (case_index, (enemy, outcome, restore_input, game_over, max_rounds, cast_stage)) in [
        (7301, BattleOutcome::Victory, true, true, i32::MAX, None),
        (7301, BattleOutcome::Victory, false, true, i32::MAX, None),
        (706, BattleOutcome::Defeat, true, false, i32::MAX, None),
        (7301, BattleOutcome::Defeat, true, false, i32::MAX, None),
        (706, BattleOutcome::Victory, true, true, 0, None),
        (
            706,
            BattleOutcome::Victory,
            true,
            true,
            1,
            Some("preparing"),
        ),
        (706, BattleOutcome::Victory, true, true, 1, Some("casting")),
        (
            706,
            BattleOutcome::Victory,
            true,
            true,
            1,
            Some("after_effect"),
        ),
        (
            706,
            // The native driver also services the auto-opened command wheel.
            // Its turn sequence against the two B06s differs from the fallback.
            if native_ui {
                BattleOutcome::Defeat
            } else {
                BattleOutcome::Victory
            },
            true,
            false,
            i32::MAX,
            Some("xue_jian"),
        ),
        (7301, BattleOutcome::Defeat, false, true, i32::MAX, None),
    ]
    .into_iter()
    .enumerate()
    {
        if defeat_only && (outcome != BattleOutcome::Defeat || enemy != 7301) {
            continue;
        }
        let xue_trial = cast_stage == Some("xue_jian");
        let cast_stage = cast_stage.filter(|stage| *stage != "xue_jian");
        let enemy_slot = if xue_trial { 8 } else { 5 };
        let source = if xue_trial { 1 } else { 0 };
        persistent
            .borrow_mut()
            .party_mut()
            .set_in_team(1, xue_trial);
        *persistent.borrow_mut().stats_mut() = initial_stats.clone();
        if outcome == BattleOutcome::Victory || enemy == 706 {
            for _ in 0..39 {
                assert!(persistent.borrow_mut().advance_level(0, &data));
                if xue_trial {
                    assert!(persistent.borrow_mut().advance_level(1, &data));
                }
            }
            persistent
                .borrow_mut()
                .stats_mut()
                .fill_all_resources(&data);
        }
        if outcome == BattleOutcome::Defeat && enemy != 706 {
            assert!(
                persistent
                    .borrow_mut()
                    .stats_mut()
                    .set_resource(0, Resource::Hp, 1, &data,)
            );
        }
        state
            .story_battle_mut()
            .configure(BattleSettings {
                game_over_enabled: game_over,
                max_rounds,
                ..Default::default()
            })
            .unwrap();
        state.set_adv_input_enabled(restore_input);
        let before = persistent.borrow().battle_fields();
        let (owner_scene, owner_roles) = encounter_owner_fixture(crate::GameType::PAL3);
        let owned = case_index % 2 == 1;
        let emissive_factor = if owned { 0.7 } else { 0. };
        let mut world_lighting = adventure.lighting().clone();
        world_lighting.emissive_scale = emissive_factor;
        adventure.set_lighting(world_lighting);
        let enemies = if xue_trial {
            [0, 0, 0, 706, 706, 0]
        } else {
            [
                enemy as i32,
                0,
                0,
                0,
                0,
                if cast_stage.is_some() { 7301 } else { 0 },
            ]
        };
        let id = if owned {
            state.request_battle(enemies, owner_scene.capture_encounter_owner(2))
        } else {
            state.request_story_battle(enemies)
        }
        .unwrap();
        let mut driver = StoryBattleTrial::default();
        driver.ui_skin = skin.clone();
        assert!(ui_frame(&ui_manager, |manager| driver
            .update(&mut state, &scenes, manager, 0.)));
        context.context_mut().render();
        assert!(driver.blocked.is_none(), "{:?}", driver.blocked);
        assert!(!adventure.is_active());
        assert!(!std::ptr::eq(&*scenes.scene().unwrap(), &*adventure));
        assert_eq!(
            scenes.scene().unwrap().lighting().emissive_scale,
            emissive_factor
        );
        let mut attacks = 0;
        let mut enemy_acted = false;
        let initial_enemy_hp = driver
            .active
            .as_ref()
            .unwrap()
            .host
            .commands()
            .battle()
            .actor(enemy_slot)
            .unwrap()
            .vitals
            .current
            .hp;
        let initial_enemy_mp = driver
            .active
            .as_ref()
            .unwrap()
            .host
            .commands()
            .battle()
            .actor(enemy_slot)
            .unwrap()
            .vitals
            .current
            .mp;
        let mut enemy_cast = false;
        let mut cast_queued = false;
        let mut round_armed = false;
        let mut checked_pause = false;
        for _ in 0..18000 {
            if let Some(active) = &mut driver.active {
                active.host.arena().scene.set_active(true);
                if let Some(stage) = cast_stage {
                    use crate::openpal3::combat::timeline::READY_THRESHOLD;
                    if active.host.entry_finished() && !cast_queued {
                        let timeline = active
                            .host
                            .commands_mut_for_test()
                            .battle_mut_for_test()
                            .timeline_mut();
                        timeline.hold_actor(10, true);
                        timeline.set_progress(5, READY_THRESHOLD, 0, false);
                        active.host.queue_enemy_spell_for_test(5, 207, 0);
                        cast_queued = true;
                    }
                    if cast_queued
                        && !round_armed
                        && match stage {
                            "preparing" => true,
                            "casting" => enemy_acted,
                            "after_effect" => {
                                active
                                    .host
                                    .commands()
                                    .battle()
                                    .actor(5)
                                    .unwrap()
                                    .vitals
                                    .current
                                    .mp
                                    < initial_enemy_mp
                            }
                            _ => unreachable!(),
                        }
                    {
                        let timeline = active
                            .host
                            .commands_mut_for_test()
                            .battle_mut_for_test()
                            .timeline_mut();
                        timeline.hold_actor(10, false);
                        timeline.set_progress(10, READY_THRESHOLD - 1, 0, false);
                        round_armed = true;
                    }
                }
                let enemy_role = RoleController::get_role_controller(
                    active.host.arena().actor(enemy_slot).unwrap(),
                )
                .unwrap();
                enemy_acted |= matches!(
                    enemy_role
                        .inner::<RoleController>()
                        .active_animation_name()
                        .as_str(),
                    "g" | "x1" | "x2"
                );
                enemy_cast |= active
                    .host
                    .commands()
                    .battle()
                    .actor(enemy_slot)
                    .unwrap()
                    .vitals
                    .current
                    .mp
                    < initial_enemy_mp;
                if native_ui && xue_trial && enemy_acted && max_rounds == i32::MAX {
                    active
                        .host
                        .commands_mut_for_test()
                        .battle_mut_for_test()
                        .timeline_mut()
                        .hold_actor(source, false);
                }
                if active.result.is_none()
                    && (outcome == BattleOutcome::Victory || xue_trial)
                    && max_rounds == i32::MAX
                    && enemy_acted
                    && active
                        .host
                        .commands()
                        .ready_actors()
                        .any(|slot| slot == source)
                    && (xue_trial || !active.host.has_pending_presentations())
                    && active.host.select_source(source)
                {
                    let target = (5..ACTOR_SLOTS)
                        .find(|&slot| {
                            active
                                .host
                                .commands()
                                .battle()
                                .actor(slot)
                                .is_some_and(|actor| {
                                    actor.vitals.enabled && actor.vitals.current.hp > 0
                                })
                        })
                        .unwrap();
                    assert!(active.host.select_attack_target(target));
                    attacks += 1;
                } else if native_ui && active.result.is_none() {
                    if outcome == BattleOutcome::Defeat && !xue_trial {
                        // Keep slot 0 unguarded so Defeat fixtures take full enemy damage
                        // instead of pausing the timeline on an auto-opened wheel or defending.
                        active
                            .host
                            .commands_mut_for_test()
                            .battle_mut_for_test()
                            .timeline_mut()
                            .set_progress(0, 0, 0, false);
                        active.host.cancel_selection();
                    } else if let Some(open) = active.host.command_ui().selected_source() {
                        // With BattleUiSkin installed, native PAL3 auto-opens the command wheel
                        // for ready party slots and pauses the timeline until the player acts;
                        // hold non-source slots (or yield while waiting for enemy turns / round limits).
                        if open != source {
                            let timeline = active
                                .host
                                .commands_mut_for_test()
                                .battle_mut_for_test()
                                .timeline_mut();
                            timeline.set_progress(open, 0, 0, false);
                            timeline.hold_actor(open, true);
                            active.host.cancel_selection();
                        } else if xue_trial && max_rounds == i32::MAX && !enemy_acted {
                            let timeline = active
                                .host
                                .commands_mut_for_test()
                                .battle_mut_for_test()
                                .timeline_mut();
                            timeline.set_progress(
                                open,
                                crate::openpal3::combat::timeline::READY_THRESHOLD - 1,
                                0,
                                false,
                            );
                            timeline.hold_actor(open, true);
                            active.host.cancel_selection();
                        } else if !active.host.select_defend() {
                            active
                                .host
                                .commands_mut_for_test()
                                .battle_mut_for_test()
                                .timeline_mut()
                                .set_progress(
                                    open,
                                    crate::openpal3::combat::timeline::READY_THRESHOLD - 1,
                                    0,
                                    false,
                                );
                            active.host.cancel_selection();
                        }
                    }
                }
            }
            ui_frame(&ui_manager, |manager| {
                driver.update(&mut state, &scenes, manager, 1. / 60.)
            });
            context.context_mut().render();
            assert!(driver.blocked.is_none(), "{:?}", driver.blocked);
            scenes.scene().unwrap().update(1. / 60.);
            if !checked_pause {
                let active = driver.active.as_ref().unwrap();
                let role =
                    RoleController::get_role_controller(active.host.arena().actor(source).unwrap())
                        .unwrap();
                let role = role.inner::<RoleController>();
                let animation = role.active_animation();
                let mesh = animation.inner::<radiance::components::mesh::AnimatedMeshComponent>();
                if role.active_animation_name() == "z01" && !mesh.is_to_end() {
                    for _ in 0..3 {
                        ui_frame(&ui_manager, |manager| {
                            driver.update(&mut state, &scenes, manager, 0.)
                        });
                        context.context_mut().render();
                        scenes.scene().unwrap().update(10.);
                    }
                    assert!(
                        !mesh.is_to_end(),
                        "Paused trial playback advanced on the renderer clock"
                    );
                    checked_pause = true;
                }
            }
            if driver.active.as_ref().unwrap().result.is_some() {
                break;
            }
        }
        let active = driver.active.as_ref().unwrap();
        assert_eq!(
            active.result.as_ref().map(|result| result.0),
            Some(outcome),
            "enemy {enemy}, source {source}, attacks {attacks}, actor {:?}",
            active.host.commands().battle().actor(source)
        );
        assert!(active.host.entry_finished());
        if max_rounds == i32::MAX {
            assert!(enemy_acted);
        }
        if enemy == 706
            && !xue_trial
            && (max_rounds == i32::MAX || cast_stage == Some("after_effect"))
        {
            assert!(
                enemy_cast,
                "B06 never applied its actual AI-selected spell; source {source}"
            );
        }
        if xue_trial {
            assert!(attacks > 0);
            assert!(
                active
                    .host
                    .commands()
                    .battle()
                    .actor(enemy_slot)
                    .unwrap()
                    .vitals
                    .current
                    .hp
                    < initial_enemy_hp,
                "Xue Jian's authored attack markers never damaged the enemy"
            );
        }
        if max_rounds != i32::MAX {
            assert_eq!(attacks, 0);
            assert_eq!(active.host.commands().rounds(), max_rounds);
            assert!(
                active
                    .host
                    .commands()
                    .battle()
                    .actor(enemy_slot)
                    .unwrap()
                    .vitals
                    .enabled
            );
            if cast_stage.is_some() {
                assert!(active.host.has_pending_presentations(), "{cast_stage:?}");
                assert!(round_armed);
            }
            let resources = active
                .host
                .commands()
                .battle()
                .actor(0)
                .unwrap()
                .vitals
                .current;
            let poison = active
                .host
                .commands()
                .battle()
                .actor(0)
                .unwrap()
                .poison
                .clone();
            for _ in 0..240 {
                ui_frame(&ui_manager, |manager| {
                    driver.update(&mut state, &scenes, manager, 1. / 60.)
                });
                context.context_mut().render();
                scenes.scene().unwrap().update(1. / 60.);
            }
            let frozen = driver.active.as_ref().unwrap();
            assert_eq!(
                frozen
                    .host
                    .commands()
                    .battle()
                    .actor(0)
                    .unwrap()
                    .vitals
                    .current,
                resources
            );
            assert_eq!(
                frozen.host.commands().battle().actor(0).unwrap().poison,
                poison
            );
        } else if outcome == BattleOutcome::Victory {
            assert!(attacks > 0);
            assert!(checked_pause);
            assert!(
                !active
                    .host
                    .commands()
                    .battle()
                    .actor(enemy_slot)
                    .unwrap()
                    .vitals
                    .enabled
            );
        } else {
            if !xue_trial {
                assert_eq!(attacks, 0);
            }
            assert!(
                !active
                    .host
                    .commands()
                    .battle()
                    .actor(0)
                    .unwrap()
                    .vitals
                    .enabled
            );
        }
        assert_eq!(
            persistent.borrow().battle_fields(),
            before,
            "settlement preceded confirmation"
        );
        let expected = driver
            .active
            .as_ref()
            .unwrap()
            .result
            .as_ref()
            .unwrap()
            .1
            .report()
            .clone();
        if native_ui {
            let active = driver.active.as_ref().unwrap();
            let live_ending = active.host.ending().is_some();
            if cast_stage.is_some() {
                assert!(
                    !live_ending && active.result_ui.is_some(),
                    "mid-cast max_rounds must stay on standalone result UI"
                );
            } else if outcome == BattleOutcome::Victory && !xue_trial {
                assert!(
                    live_ending && active.result_ui.is_none(),
                    "ordinary victory must use live 3D + native UI ending"
                );
            }
            let clock = if live_ending {
                Some(active.host.time())
            } else {
                active.result_ui.as_ref().unwrap().time_for_test()
            };
            for _ in 0..3 {
                ui_frame(&ui_manager, |manager| {
                    driver.update(&mut state, &scenes, manager, 0.)
                });
                context.context_mut().render();
            }
            let after_pause = driver.active.as_ref().unwrap();
            assert_eq!(
                if live_ending {
                    Some(after_pause.host.time())
                } else {
                    after_pause.result_ui.as_ref().unwrap().time_for_test()
                },
                clock,
            );
            assert_eq!(persistent.borrow().battle_fields(), before);
        }
        context
            .context_mut()
            .io_mut()
            .add_key_event(imgui::Key::Enter, true);
        ui_frame(&ui_manager, |manager| {
            driver.update(&mut state, &scenes, manager, 1. / 60.)
        });
        context.context_mut().render();
        if native_ui {
            assert!(
                driver.active.is_some(),
                "One press bypassed the result group"
            );
            assert_eq!(persistent.borrow().battle_fields(), before);
            for _ in 0..1000 {
                ui_frame(&ui_manager, |manager| {
                    driver.update(&mut state, &scenes, manager, 0.1)
                });
                context.context_mut().render();
                if driver.active.is_none() || driver.blocked.is_some() {
                    break;
                }
                assert_eq!(persistent.borrow().battle_fields(), before);
            }
        }
        assert!(driver.blocked.is_none(), "{:?}", driver.blocked);
        assert!(driver.active.is_none());
        let returned = outcome == BattleOutcome::Victory || !game_over;
        assert_eq!(
            owner_roles[1].1.inner::<RoleController>().is_active(),
            !owned || !returned,
            "Only a returning battle's captured instance may retire"
        );
        assert!(owner_roles[0].1.inner::<RoleController>().is_active());
        assert!(owner_roles[2].1.inner::<RoleController>().is_active());
        assert!(std::ptr::eq(&*scenes.scene().unwrap(), &*adventure));
        assert_eq!(adventure.is_active(), returned);
        assert_eq!(state.adv_input_enabled(), restore_input && returned);
        assert_eq!(state.story_battle().suspended(), !returned);
        assert_eq!(
            state.story_battle().script_result(),
            Some(outcome == BattleOutcome::Victory)
        );
        assert_eq!(
            persistent.borrow().money(),
            before.money + expected.money_gained
        );
        let settled = persistent.borrow().battle_fields();
        context
            .context_mut()
            .io_mut()
            .add_key_event(imgui::Key::Enter, false);
        assert_eq!(
            ui_frame(&ui_manager, |manager| driver.update(
                &mut state,
                &scenes,
                manager,
                1. / 60.
            )),
            !returned
        );
        context.context_mut().render();
        assert_eq!(persistent.borrow().battle_fields(), settled);
        if returned {
            assert!(state.take_battle_return(id).is_err());
        } else {
            assert_eq!(state.take_battle_return(id).unwrap(), None);
            assert!(driver.game_over);
        }
        assert_eq!(state.story_battle().settings(), BattleSettings::default());
    }
    let camera = adventure.camera().transform().position();
    assert_eq!(
        (camera.x, camera.y, camera.z),
        (original_camera.x, original_camera.y, original_camera.z)
    );
    scenes.unload_all_scenes();
}

#[test]
#[ignore = "requires original assets via PAL3A_ASSET_PATH; CPU scenes, not GPU rendering"]
fn shipped_pal3a_party_setup_and_models_load() {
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
                role.kind == 2
                    && !role.model.is_empty()
                    && role.attributes[0] > 0
                    && role.attributes[0] < 500
            })
        })
        .expect("authored PAL3A ordinary combat enemy");
    let persistent = PersistentState::new("OpenPAL3A".into());
    let setup = BattleSetup::new(
        persistent.party(),
        persistent.stats(),
        persistent.magic(),
        &data,
        [Some(enemy_id), None, None, None, None, None],
        Opening::Normal,
        CombatRng::new(1),
        persistent.money(),
    )
    .expect("PAL3A native starting equipment builds BattleSetup cleanly");
    assert!(setup.battle.actor(0).is_some());
    assert!(setup.battle.actor(5).is_some());

    // PAL3A datascript/action.txt maps ACT_PreAttack to z03 (PAL3 uses z04).
    for slot in 0..5 {
        let model = party_battle_model_for_game(crate::GameType::PAL3A, slot).unwrap();
        create_mv3_entity(
            Rc::clone(&assets),
            model,
            "z03",
            format!("pal3a-party-{slot}"),
            true,
        )
        .unwrap_or_else(|e| panic!("PAL3A party slot {slot} ({model}/z03): {e:?}"));
    }
}

#[test]
#[ignore = "requires original assets via PAL3A_ASSET_PATH; CPU scenes, not GPU rendering"]
fn pal3a_opcode_192_applies_wolf_form_before_first_battle_frame() {
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    ));
    let mut persistent = PersistentState::new("OpenPAL3A".into());
    persistent.set_five_wheel_charges([2, 4, 6, 8, 9]);
    let persistent = Rc::new(RefCell::new(persistent));
    let tracks = RecordedTracks::default();
    let mut state = GlobalState::new(
        assets.clone(),
        Rc::new(RecordingAudio(tracks.clone())),
        persistent,
    );
    let scenes: ComRc<ISceneManager> = ComRc::from_object(DefaultSceneManager::new());
    scenes.push_scene(assets.load_scn("m12", "1"));

    let ui_manager = crate::test_imgui::ui_manager();
    let context = ui_manager.imgui_context();
    context.context_mut().set_ini_filename(None);
    context.context_mut().io_mut().display_size = [800., 600.];
    context.context_mut().fonts().build_rgba32_texture();

    let mut lifecycle = StoryBattleLifecycle::default();
    let enemies = [0, 0, 0, 0, 0, 705];
    let mut base_speed = None;
    for wolf in [false, true] {
        if wolf {
            lifecycle.set_wolf_form_at_battle_start();
        }
        let id = lifecycle
            .request_with_music(enemies, true, wolf.then(|| "P55".to_string()), [false; 2])
            .unwrap();
        tracks.lock().unwrap().clear();
        let trial = ui_frame(&ui_manager, |manager| {
            ActiveTrial::prepare(&mut state, &scenes, manager, lifecycle.current().unwrap())
        })
        .unwrap();
        context.context_mut().render();
        let battle = trial.host.commands().battle();
        let actor = battle.actor(0).unwrap();
        assert_eq!(actor.transformed, wolf);
        assert_eq!(trial.names[0], if wolf { "107" } else { "101" });
        assert!(trial.host.arena().actor(0).unwrap().visible());
        if wolf {
            let music = assets.try_load_music_data("P55").unwrap();
            assert_eq!(tracks.lock().unwrap().as_slice(), &[music]);
            assert!(trial.restore_scene_music);
            assert_eq!(battle.actor(10).unwrap().role_id, Some(705));
            assert_eq!(actor.effective_speed(), base_speed.unwrap() * 2);
            assert_eq!(actor.transform_rounds_remaining, 9);
            assert!(!actor.reduced_pattern && !actor.can_reach_back);
            assert_eq!(battle.five_wheel_charges(), [0; 5]);
        } else {
            base_speed = Some(actor.effective_speed());
            assert_eq!(battle.five_wheel_charges(), [2, 4, 6, 8, 9]);
        }
        trial.host.arena().scene.unload();
        lifecycle.begin(id).unwrap();
        lifecycle
            .finish_presentation(id, BattleOutcome::Victory)
            .unwrap();
        lifecycle.settle::<()>(id, || Ok(())).unwrap();
        lifecycle.take_return(id).unwrap();
    }
    lifecycle.request(enemies, true).unwrap();
    assert!(!lifecycle.current().unwrap().starts_in_wolf_form);
    assert!(lifecycle.current().unwrap().music.is_none());
}

#[test]
#[ignore = "requires original assets via PAL3A_ASSET_PATH; CPU scenes, not GPU rendering"]
fn pal3a_opcode_196_loads_peach_beast_and_reverts_before_victory() {
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    ));
    let mut persistent = PersistentState::new("OpenPAL3A".into());
    persistent.party_mut().set_in_team(2, true);
    persistent.set_battle_request_flag(true, true);
    let mut snapshot = serde_json::to_value(&persistent).unwrap();
    let mut persistent: PersistentState = serde_json::from_value(snapshot.clone()).unwrap();
    assert_eq!(persistent.battle_request_flags(), [false, true]);
    snapshot
        .as_object_mut()
        .unwrap()
        .remove("battle_request_flags");
    let old: PersistentState = serde_json::from_value(snapshot).unwrap();
    assert_eq!(old.battle_request_flags(), [false, false]);
    persistent.set_battle_request_flag(false, true);
    persistent.set_battle_request_flag(true, false);

    let tracks = RecordedTracks::default();
    let mut state = GlobalState::new(
        assets.clone(),
        Rc::new(RecordingAudio(tracks.clone())),
        Rc::new(RefCell::new(persistent)),
    );
    let scenes: ComRc<ISceneManager> = ComRc::from_object(DefaultSceneManager::new());
    scenes.push_scene(assets.load_scn("m17", "1"));
    let ui_manager = crate::test_imgui::ui_manager();
    let context = ui_manager.imgui_context();
    context.context_mut().set_ini_filename(None);
    context.context_mut().io_mut().display_size = [800., 600.];
    context.context_mut().fonts().build_rgba32_texture();

    state
        .story_battle_mut()
        .set_peach_beast_form_at_battle_start();
    let id = state
        .request_story_battle_with_music([0, 0, 0, 0, 0, 719], "P31".into())
        .unwrap();
    let request = state.story_battle().current().unwrap().clone();
    assert_eq!(request.battle_request_flags, [true, false]);
    let mut trial = ui_frame(&ui_manager, |manager| {
        ActiveTrial::prepare(&mut state, &scenes, manager, &request)
    })
    .unwrap();
    context.context_mut().render();
    let battle = trial.host.commands().battle();
    let actor = battle.actor(2).unwrap();
    assert!(actor.transformed && actor.magic_barrier && !actor.cannot_evade);
    assert_eq!(actor.vitals.current.hp, 400);
    assert_eq!(actor.vitals.maximum.hp, 400);
    assert_eq!(actor.transform_rounds_remaining, 5);
    assert_eq!(trial.names[2], "106");
    assert!(
        battle
            .actor(10)
            .is_some_and(|actor| actor.role_id == Some(719))
    );
    let sound = assets.load_snd_data("wd014").unwrap();
    assert_eq!(
        tracks
            .lock()
            .unwrap()
            .iter()
            .filter(|data| **data == sound)
            .count(),
        1,
    );
    let beast = trial.host.arena().actor(2).unwrap();
    super::super::guard_presentation::GuardPresentation::preflight(battle, 2, &beast).unwrap();
    let saved_hp = actor.transform_saved_hp;
    let changes = trial.host.take_victory_party_reversions();
    assert_eq!(changes, [(2, "103")]);
    trial.apply_party_model(&state, 2, "103").unwrap();
    let expiry_sound = assets.load_snd_data("wd020").unwrap();
    assert!(!tracks.lock().unwrap().contains(&expiry_sound));
    let human = RoleController::get_role_controller(trial.host.arena().actor(2).unwrap()).unwrap();
    let human = human.inner::<RoleController>();
    assert_eq!(human.model_name(), "103");
    assert!(human.prepare_anim("z15"));
    assert_eq!(
        trial
            .host
            .commands()
            .battle()
            .actor(2)
            .unwrap()
            .vitals
            .current
            .hp,
        saved_hp
    );
    trial.host.arena().scene.unload();

    let mut trial = ui_frame(&ui_manager, |manager| {
        ActiveTrial::prepare(&mut state, &scenes, manager, &request)
    })
    .unwrap();
    context.context_mut().render();
    trial.host.arena().scene.set_active(true);
    let beast = trial.host.arena().actor(2).unwrap();
    let role = RoleController::get_role_controller(beast.clone()).unwrap();
    let role = role.inner::<RoleController>();
    let battle = trial.host.commands_mut_for_test().battle_mut_for_test();
    battle.mutate_hp_for_test(2, -350);
    assert_eq!(
        super::super::reaction_presentation::idle_clip_with(
            battle.action_clips(),
            2,
            battle.actor(2).unwrap(),
        ),
        "z03",
    );
    battle.actor_mut_for_test(2).unwrap().vitals.defending = true;
    let playback = role.playback_id();
    let _reaction =
        super::super::reaction_presentation::HitReaction::start(battle, 2, beast).unwrap();
    assert_eq!(role.playback_id(), playback);
    battle.mutate_hp_for_test(2, -500);
    let step = trial.host.advance_trial(0., &mut trial.terminal).unwrap();
    assert_eq!(step.party_transforms, [(2, "103")]);
    trial.apply_fighting_step(&mut state, &step).unwrap();
    assert!(!tracks.lock().unwrap().contains(&expiry_sound));
    let human = RoleController::get_role_controller(trial.host.arena().actor(2).unwrap()).unwrap();
    assert_eq!(human.inner::<RoleController>().model_name(), "103");
    assert_eq!(
        trial
            .host
            .commands()
            .battle()
            .actor(2)
            .unwrap()
            .vitals
            .current
            .hp,
        0
    );
    trial.host.advance_trial(0., &mut trial.terminal).unwrap();
    assert!(human.inner::<RoleController>().prepare_anim("z13"));
    trial.host.arena().scene.unload();

    let mut trial = ui_frame(&ui_manager, |manager| {
        ActiveTrial::prepare(&mut state, &scenes, manager, &request)
    })
    .unwrap();
    context.context_mut().render();
    trial.host.arena().scene.set_active(true);
    tracks.lock().unwrap().clear();
    for turn in 1..=6 {
        if turn <= 5 {
            trial
                .host
                .commands_mut_for_test()
                .battle_mut_for_test()
                .process_poison_turn(2)
                .unwrap();
        }
        let step = trial.host.advance_trial(0., &mut trial.terminal).unwrap();
        if turn == 5 {
            assert_eq!(step.party_transforms, [(2, "103")]);
            assert_eq!(
                step.effect_audio
                    .iter()
                    .filter(|cue| cue.name == "wd020")
                    .count(),
                1
            );
        } else {
            assert!(step.party_transforms.is_empty());
        }
        trial.apply_fighting_step(&mut state, &step).unwrap();
        assert_eq!(
            tracks
                .lock()
                .unwrap()
                .iter()
                .filter(|data| **data == expiry_sound)
                .count(),
            if turn >= 5 { 2 } else { 0 },
        );
    }
    trial.host.arena().scene.unload();

    state.story_battle_mut().begin(id).unwrap();
    state
        .story_battle_mut()
        .finish_presentation(id, BattleOutcome::Victory)
        .unwrap();
    state
        .story_battle_mut()
        .settle::<()>(id, || Ok(()))
        .unwrap();
    state.take_battle_return(id).unwrap();
    state.request_story_battle([719, 0, 0, 0, 0, 0]).unwrap();
    assert!(
        !state
            .story_battle()
            .current()
            .unwrap()
            .starts_in_peach_beast_form
    );
    assert_eq!(
        state.story_battle().current().unwrap().battle_request_flags,
        [true, false]
    );
}

#[test]
#[ignore = "requires original assets via PAL3A_ASSET_PATH; CPU scenes, not GPU rendering"]
fn shipped_m19_carryover_flows_from_721_settlement_into_722_setup() {
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3A,
    ));
    let data = assets.stats_data();
    let persistent = Rc::new(RefCell::new(PersistentState::new("OpenPAL3A".into())));
    let mut state = GlobalState::new(assets.clone(), Rc::new(SilentAudio), persistent);
    state.story_battle_mut().arm_m19_carryover();
    let id = state
        .request_story_battle_with_music([0, 0, 0, 0, 0, 721], "P31".into())
        .unwrap();
    let enemies = state.story_battle().current().unwrap().enemies;
    let mut battle = {
        let persistent = state.persistent_state();
        BattleSetup::new(
            persistent.party(),
            persistent.stats(),
            persistent.magic(),
            &data,
            enemies,
            Opening::Normal,
            CombatRng::new(1),
            persistent.money(),
        )
        .unwrap()
        .battle
    };
    state.story_battle_mut().begin(id).unwrap();
    let party = &mut battle.actor_mut_for_test(0).unwrap().vitals;
    party.current.hp = 10;
    party.current.mp = 3;
    let mut money = 0;
    party.change_hp(-60, &mut money);
    party.change_mp(-20);
    let enemy = &mut battle.actor_mut_for_test(10).unwrap().vitals;
    enemy.change_hp(-1_000_000, &mut money);
    enemy.change_mp(-50);
    assert_eq!(enemy.party_losses(), Default::default());
    state
        .story_battle_mut()
        .finish_presentation(id, BattleOutcome::Victory)
        .unwrap();
    state.settle_story_battle(id, &battle, false).unwrap();
    state.take_battle_return(id).unwrap();

    let scenes: ComRc<ISceneManager> = ComRc::from_object(DefaultSceneManager::new());
    scenes.push_scene(assets.load_scn("m19", "2"));
    let ui_manager = crate::test_imgui::ui_manager();
    let context = ui_manager.imgui_context();
    context.context_mut().set_ini_filename(None);
    context.context_mut().io_mut().display_size = [800., 600.];
    context.context_mut().fonts().build_rgba32_texture();
    state
        .request_story_battle_with_music([0, 0, 0, 0, 0, 722], "P33".into())
        .unwrap();
    let request = state.story_battle().current().unwrap().clone();
    let trial = ui_frame(&ui_manager, |manager| {
        ActiveTrial::prepare(&mut state, &scenes, manager, &request)
    })
    .unwrap();
    context.context_mut().render();
    let boss = trial.host.commands().battle().actor(10).unwrap();
    let base = data.combat_role(722).unwrap();
    assert_eq!(boss.vitals.current, boss.vitals.maximum);
    assert_eq!(boss.vitals.current.hp, base.attributes[0] + 60);
    assert_eq!(boss.vitals.current.qi, base.attributes[1]);
    assert_eq!(boss.vitals.current.mp, base.attributes[2] + 20);
    trial.host.arena().scene.unload();
    scenes.unload_all_scenes();
}

#[test]
#[ignore = "requires original assets via PAL3A_ASSET_PATH; CPU scenes, not GPU rendering"]
fn shipped_pal3a_trial_prepares_with_native_ui_and_restores_scene() {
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
                role.kind == 2
                    && !role.model.is_empty()
                    && role.attributes[0] > 0
                    && role.attributes[0] < 500
            })
        })
        .expect("authored PAL3A ordinary combat enemy") as i32;
    let mut persistent = PersistentState::new("OpenPAL3A".into());
    for _ in 0..20 {
        assert!(persistent.advance_level(0, &data));
    }
    persistent.stats_mut().fill_all_resources(&data);
    let persistent = Rc::new(RefCell::new(persistent));
    let mut state = GlobalState::new(assets.clone(), Rc::new(SilentAudio), persistent);
    state.story_battle_mut().enable_trial();
    let scenes: ComRc<ISceneManager> = ComRc::from_object(DefaultSceneManager::new());
    let adventure = assets.load_scn("m12", "1");
    scenes.push_scene(adventure.clone());
    adventure.set_active(true);

    let ui_manager = crate::test_imgui::ui_manager();
    let context = ui_manager.imgui_context();
    context.context_mut().set_ini_filename(None);
    context.context_mut().io_mut().display_size = [800., 600.];
    context.context_mut().fonts().build_rgba32_texture();

    let mut finite = StoryBattleLifecycle::default();
    finite
        .configure(BattleSettings {
            max_rounds: 1,
            must_fail: true,
            ..Default::default()
        })
        .unwrap();
    finite.request([enemy_id, 0, 0, 0, 0, 0], true).unwrap();
    let trial = ui_frame(&ui_manager, |manager| {
        ActiveTrial::prepare(&mut state, &scenes, manager, finite.current().unwrap())
    })
    .expect("PAL3A finite must-fail must enter the trial");
    context.context_mut().render();
    assert!(trial.host.commands().battle().must_fail());
    assert_eq!(trial.terminal.phase(), TerminalPhase::Fighting);
    assert_eq!(trial.host.commands().rounds(), 0);
    trial.host.arena().scene.unload();
    assert!(adventure.is_active());

    struct Textures;
    impl radiance_scripting::TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let cache =
        radiance_scripting::services::texture_cache::ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &radiance_scripting::services::sprite::SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let mut driver = StoryBattleTrial {
        ui_skin: Some(skin),
        ..StoryBattleTrial::default()
    };

    let id = state
        .request_battle([enemy_id, 0, 0, 0, 0, 0], None)
        .unwrap();
    assert!(ui_frame(&ui_manager, |manager| driver
        .update(&mut state, &scenes, manager, 0.)));
    context.context_mut().render();
    assert!(driver.blocked.is_none(), "{:?}", driver.blocked);
    assert!(!adventure.is_active());
    assert_eq!(driver.active.as_ref().unwrap().id, id);

    let mut guarded = false;
    let mut attacks = 0u32;
    for _ in 0..12000 {
        if let Some(active) = &mut driver.active {
            active.host.arena().scene.set_active(true);
            if active.result.is_none()
                && active.host.entry_finished()
                && active.host.commands().ready_actors().any(|slot| slot == 0)
                && !active.host.has_pending_presentations()
                && active.host.select_source(0)
            {
                if !guarded {
                    assert!(active.host.select_defend());
                    guarded = true;
                } else if active
                    .host
                    .commands()
                    .battle()
                    .actor(5)
                    .is_some_and(|actor| actor.vitals.enabled && actor.vitals.current.hp > 0)
                {
                    assert!(active.host.select_attack_target(5));
                    attacks += 1;
                }
            }
        }
        ui_frame(&ui_manager, |manager| {
            driver.update(&mut state, &scenes, manager, 1. / 60.)
        });
        context.context_mut().render();
        assert!(driver.blocked.is_none(), "{:?}", driver.blocked);
        scenes.scene().unwrap().update(1. / 60.);
        if driver.active.as_ref().is_some_and(|a| a.result.is_some()) {
            break;
        }
    }
    assert!(guarded, "PAL3A slot 0 should execute Guard (z061/z062)");
    assert!(
        attacks > 0,
        "PAL3A slot 0 should execute Melee Attack (z04/z01/z03)"
    );
    let outcome = driver
        .active
        .as_ref()
        .and_then(|a| a.result.as_ref().map(|(outcome, _)| *outcome))
        .expect("PAL3A battle should reach Victory");
    assert_eq!(outcome, BattleOutcome::Victory);

    let active = driver.active.as_ref().unwrap();
    assert!(
        active.host.ending().is_some() && active.result_ui.is_none(),
        "PAL3A ordinary victory must use live 3D (z15) + native UI ending"
    );

    // Dismiss PAL3A native victory UI and confirm adventure scene restoration.
    context
        .context_mut()
        .io_mut()
        .add_key_event(imgui::Key::Enter, true);
    ui_frame(&ui_manager, |manager| {
        driver.update(&mut state, &scenes, manager, 1. / 60.)
    });
    context.context_mut().render();
    context
        .context_mut()
        .io_mut()
        .add_key_event(imgui::Key::Enter, false);
    for _ in 0..1000 {
        ui_frame(&ui_manager, |manager| {
            driver.update(&mut state, &scenes, manager, 0.1)
        });
        context.context_mut().render();
        assert!(driver.blocked.is_none(), "{:?}", driver.blocked);
        if driver.active.is_none() {
            break;
        }
    }
    assert!(
        driver.active.is_none(),
        "PAL3A trial should settle and close"
    );
    assert!(
        adventure.is_active(),
        "PAL3A adventure scene should be restored"
    );
    assert!(std::ptr::eq(&*scenes.scene().unwrap(), &*adventure));
    scenes.unload_all_scenes();
}

fn run_shipped_ordinary_world_encounter_trial(
    game: crate::GameType,
    asset_path: String,
    scene_name: &str,
    sub_scene: &str,
) {
    use radiance::comdef::IEntityExt;

    let game_name = game.app_name();
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(UnusedFactory),
        Rc::new(packfs::init_virtual_fs(asset_path, None)),
        game,
    ));
    let data = assets.stats_data();
    let mut persistent = PersistentState::new(game_name.to_owned());
    persistent.set_scene_name(scene_name.to_owned(), sub_scene.to_owned());
    for _ in 0..25 {
        assert!(persistent.advance_level(0, &data));
    }
    persistent.stats_mut().fill_all_resources(&data);
    let persistent = Rc::new(RefCell::new(persistent));
    let mut state = GlobalState::new(assets.clone(), Rc::new(SilentAudio), persistent);
    state.play_default_bgm();
    let expected_scene_bgm = state.current_bgm().map(str::to_owned);
    state.story_battle_mut().enable_trial();
    assert!(
        state.combat_bgm(scene_name).is_some(),
        "{game_name} {scene_name} should resolve a combat BGM from music.txt"
    );

    let scenes: ComRc<ISceneManager> = ComRc::from_object(DefaultSceneManager::new());
    let adventure = assets.load_scn(scene_name, sub_scene);
    scenes.push_scene(adventure.clone());
    adventure.set_active(true);

    let scn_comp = scenes.scn_scene().unwrap();
    let scn = scn_comp.inner::<ScnScene>();
    // Find the first active monster (b1 == 2) with a valid enemy palette and move the controlled player into contact.
    let (monster_pos, monster_entity) = scn
        .scn_roles()
        .iter()
        .filter(|r| r.b1 == 2 && r.dw74 != 0)
        .find_map(|r| {
            let entity = scn.get_role_entity(r.index as i32)?;
            let pos = entity.transform().borrow().position();
            Some((pos, entity))
        })
        .expect("shipped dungeon scene must contain an active monster");
    let player = scn
        .get_role_entity(state.role_controlled())
        .expect("controlled party leader must exist");
    let mut contact_pos = monster_pos;
    if game == crate::GameType::PAL3 {
        // Still within the normal contact radius, but on opposite sides of the
        // fixed 12-unit and extent-derived X tile boundaries in shipped M01/1.
        contact_pos.x += 6.;
        contact_pos.z -= 10.;
    }
    player.transform().borrow_mut().set_position(&contact_pos);
    let player_controller = RoleController::get_role_controller(player.clone()).unwrap();
    let leader = player_controller.inner::<RoleController>();
    leader.set_native_presence(1);
    let mut move_target = contact_pos;
    move_target.x += 120.;
    leader.start_team_movement(move_target, false).unwrap();
    leader.run();
    assert!(leader.script_task_active());
    // Ensure a second monster exists if present so we can verify selective owner retirement.
    let other_monster = scn
        .scn_roles()
        .iter()
        .filter(|r| r.b1 == 2 && r.dw74 != 0)
        .filter(|r| game != crate::GameType::PAL3 || r.dw74 == 7303)
        .filter_map(|r| scn.get_role_entity(r.index as i32))
        .find(|e| !std::ptr::eq(&**e, &*monster_entity));

    let trigger = scn
        .poll_world_encounter(&player, state.role_input_counter(), 0)
        .expect("walking into a shipped monster must trigger a world encounter");
    if game == crate::GameType::PAL3 {
        assert_eq!(
            (trigger.source_ordinal, trigger.count, trigger.palette),
            (0, 1, [7301, 0, 0])
        );
        assert_eq!(trigger.approach, EncounterApproach::Normal);
        let terrain = scn.combat_terrain_at_role(state.role_controlled());
        let config = super::super::arena::ArenaConfig::load(&assets).unwrap();
        let selection = config.select(scene_name, sub_scene, terrain).unwrap();
        assert_eq!(
            (terrain, selection.name.as_str(), selection.element),
            (2, "z01", 4)
        );
    }
    let (contact_role, contact_transform, contact_clip, _) = adventure_pose(&player);
    let other_pose = other_monster.as_ref().map(adventure_pose);
    assert!(monster_entity.visible());
    assert_ne!(trigger.palette, [0, 0, 0]);
    assert!(trigger.count > 0);

    let id = state
        .request_world_encounter(trigger)
        .expect("ordinary world encounter must enter battle");
    let player_pose = adventure_pose(&player);
    assert_eq!(leader.state(), crate::openpal3::scene::RoleState::Idle);
    assert!(!leader.script_task_active());
    assert_ne!(player_pose.2, contact_clip);
    assert_eq!(player_pose.0, contact_role);
    assert_eq!(player_pose.1, contact_transform);

    let ui_manager = crate::test_imgui::ui_manager();
    let context = ui_manager.imgui_context();
    context.context_mut().set_ini_filename(None);
    context.context_mut().io_mut().display_size = [800., 600.];
    context.context_mut().fonts().build_rgba32_texture();
    struct Textures;
    impl radiance_scripting::TextureResolver for Textures {
        fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
            Some(imgui::TextureId::from(id as usize))
        }
    }
    let cache =
        radiance_scripting::services::texture_cache::ImguiTextureCache::new(Rc::new(UnusedFactory));
    let skin = Rc::new(
        super::super::ui_skin::BattleUiSkin::load(
            &assets,
            &radiance_scripting::services::sprite::SpriteUploader::new(&cache),
            Rc::new(RefCell::new(Textures)),
        )
        .unwrap(),
    );
    let mut driver = StoryBattleTrial {
        ui_skin: Some(skin),
        ..StoryBattleTrial::default()
    };

    assert!(ui_frame(&ui_manager, |manager| driver
        .update(&mut state, &scenes, manager, 0.)));
    context.context_mut().render();
    assert!(driver.blocked.is_none(), "{:?}", driver.blocked);
    assert_eq!(driver.active.as_ref().unwrap().id, id);
    assert!(!adventure.is_active());
    let active = driver.active.as_ref().unwrap();
    let battle = active.host.commands().battle();
    if game == crate::GameType::PAL3 {
        assert_eq!(battle.ground_element(), 5);
    }
    let opening = battle.opening();
    for slot in 0..ACTOR_SLOTS {
        let Some(entity) = active.host.arena().actor(slot) else {
            continue;
        };
        let matrix = entity.transform().borrow().matrix().floats().to_owned();
        let yaw = matrix[0][2].atan2(matrix[2][2]).to_degrees();
        let expected = super::super::arena::spawn_yaw(slot, opening);
        let delta = (yaw - expected + 180.).rem_euclid(360.) - 180.;
        assert!(
            delta.abs() < 0.01,
            "{game_name} slot {slot} opening {opening:?}: {yaw} vs {expected}"
        );
    }

    // Drive battle to Victory via melee attacks.
    for _ in 0..16000 {
        if let Some(active) = &mut driver.active {
            active.host.arena().scene.set_active(true);
            if active.result.is_none()
                && active.host.entry_finished()
                && active.host.commands().ready_actors().any(|slot| slot == 0)
                && !active.host.has_pending_presentations()
                && active.host.select_source(0)
            {
                if let Some(target) = (5..11).find(|&slot| {
                    active
                        .host
                        .commands()
                        .battle()
                        .actor(slot)
                        .is_some_and(|a| a.vitals.enabled && a.vitals.current.hp > 0)
                }) {
                    assert!(active.host.select_attack_target(target));
                }
            }
        }
        ui_frame(&ui_manager, |manager| {
            driver.update(&mut state, &scenes, manager, 1. / 60.)
        });
        context.context_mut().render();
        assert!(driver.blocked.is_none(), "{:?}", driver.blocked);
        scenes.scene().unwrap().update(1. / 60.);
        if driver.active.as_ref().is_some_and(|a| a.result.is_some()) {
            break;
        }
    }
    assert_eq!(
        driver
            .active
            .as_ref()
            .and_then(|a| a.result.as_ref().map(|(o, _)| *o)),
        Some(BattleOutcome::Victory),
        "{game_name} ordinary world encounter should reach Victory"
    );

    // Dismiss native victory UI and verify scene restore + selective monster retirement.
    context
        .context_mut()
        .io_mut()
        .add_key_event(imgui::Key::Enter, true);
    ui_frame(&ui_manager, |manager| {
        driver.update(&mut state, &scenes, manager, 1. / 60.)
    });
    context.context_mut().render();
    context
        .context_mut()
        .io_mut()
        .add_key_event(imgui::Key::Enter, false);
    for _ in 0..1000 {
        ui_frame(&ui_manager, |manager| {
            driver.update(&mut state, &scenes, manager, 0.1)
        });
        context.context_mut().render();
        assert!(driver.blocked.is_none(), "{:?}", driver.blocked);
        if driver.active.is_none() {
            break;
        }
    }
    assert!(driver.active.is_none());
    assert!(adventure.is_active());
    assert!(std::ptr::eq(&*scenes.scene().unwrap(), &*adventure));
    assert_eq!(
        adventure_pose(&player),
        player_pose,
        "{game_name} battle must preserve the leader's stopped field pose and playback"
    );
    assert_eq!(
        state.current_bgm(),
        expected_scene_bgm.as_deref(),
        "{game_name} adventure BGM must be restored after battle settlement"
    );
    assert!(
        !monster_entity.visible(),
        "{game_name} defeated world monster must be retired after battle settlement"
    );
    if let Some(other) = other_monster {
        assert_eq!(
            adventure_pose(&other),
            other_pose.unwrap(),
            "{game_name} battle must not change an uninvolved monster's full pose or playback"
        );
        assert!(
            other.visible(),
            "{game_name} other uninvolved monsters must remain active"
        );
        player
            .transform()
            .borrow_mut()
            .set_position(&other.transform().borrow().position());
        let next = scn
            .poll_world_encounter(&player, state.role_input_counter(), 0)
            .expect("second monster must trigger after restoring adventure");
        let next_palette = next.palette;
        let next_id = state.request_world_encounter(next).unwrap();
        let mut initial_mp = None;
        for _ in 0..1200 {
            if game == crate::GameType::PAL3
                && initial_mp.is_none()
                && let Some(active) = &mut driver.active
                && active.host.entry_finished()
            {
                let battle = active.host.commands_mut_for_test().battle_mut_for_test();
                let caster = battle.actor_mut_for_test(10).unwrap();
                assert_eq!(caster.role_id, Some(7303));
                caster.vitals.maximum.mp = 100;
                caster.vitals.current.mp = 100;
                initial_mp = Some(caster.vitals.current.mp);
                battle.timeline_mut().set_progress(
                    10,
                    super::super::timeline::READY_THRESHOLD,
                    0,
                    false,
                );
                active.host.queue_enemy_spell_for_test(10, 202, 10);
            }
            assert!(ui_frame(&ui_manager, |manager| driver.update(
                &mut state,
                &scenes,
                manager,
                1. / 60.
            )));
            context.context_mut().render();
            assert!(
                driver.blocked.is_none(),
                "second encounter {:?}: {:?}",
                next_palette,
                driver.blocked
            );
            scenes.scene().unwrap().update(1. / 60.);
        }
        assert_eq!(driver.active.as_ref().unwrap().id, next_id);
        if game == crate::GameType::PAL3 {
            let caster = driver
                .active
                .as_ref()
                .unwrap()
                .host
                .commands()
                .battle()
                .actor(10)
                .unwrap();
            assert_eq!(caster.role_id, Some(7303));
            assert!(
                caster.vitals.current.mp < initial_mp.unwrap(),
                "second encounter's enemy must cast without its missing x1 pose"
            );
        }
    }
    scenes.unload_all_scenes();
}

#[test]
#[ignore = "requires original assets via PAL3_ASSET_PATH"]
fn shipped_pal3_ordinary_world_encounter_polls_battles_and_retires_monster() {
    run_shipped_ordinary_world_encounter_trial(
        crate::GameType::PAL3,
        std::env::var("PAL3_ASSET_PATH").unwrap(),
        "m01",
        "1",
    );
}

#[test]
#[ignore = "requires original assets via PAL3A_ASSET_PATH"]
fn shipped_pal3a_ordinary_world_encounter_polls_battles_and_retires_monster() {
    run_shipped_ordinary_world_encounter_trial(
        crate::GameType::PAL3A,
        std::env::var("PAL3A_ASSET_PATH").unwrap(),
        "m01",
        "1",
    );
}

#[test]
#[ignore = "requires original assets via PAL3A_ASSET_PATH"]
fn shipped_pal3a_ambush_titles_award_at_battle_admission() {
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
    let reward_counts = |state: &PersistentState| {
        [6619, 6620].map(|id| {
            state
                .inventory()
                .stacks()
                .iter()
                .filter(|stack| stack.id == id)
                .map(|stack| stack.count)
                .sum::<i32>()
        })
    };
    let mut before = PersistentState::new(game.app_name().into());
    before.set_scene_name("m01".into(), "1".into());
    for _ in 0..99 {
        before.record_battle_opening_title(Opening::EnemiesReady, &data);
    }
    for _ in 0..149 {
        before.record_battle_opening_title(Opening::PartyReady, &data);
    }
    assert_eq!(reward_counts(&before), [0, 0]);
    let saved = serde_json::to_string(&before).unwrap();
    let ui_manager = crate::test_imgui::ui_manager();
    let context = ui_manager.imgui_context();
    context.context_mut().set_ini_filename(None);
    context.context_mut().io_mut().display_size = [800., 600.];
    context.context_mut().fonts().build_rgba32_texture();

    for (approach, opening, expected) in [
        (EncounterApproach::Normal, Opening::Normal, [0, 0]),
        (EncounterApproach::PartyBehind, Opening::PartyReady, [1, 0]),
        (
            EncounterApproach::EnemiesBehind,
            Opening::EnemiesReady,
            [0, 1],
        ),
    ] {
        let persistent = Rc::new(RefCell::new(serde_json::from_str(&saved).unwrap()));
        let mut state = GlobalState::new(assets.clone(), Rc::new(SilentAudio), persistent);
        state.story_battle_mut().enable_trial();
        state
            .story_battle_mut()
            .request_ordinary(
                [Some(7301), None, None, None, None, None],
                approach,
                true,
                [false; 2],
            )
            .unwrap();
        let scenes: ComRc<ISceneManager> = ComRc::from_object(DefaultSceneManager::new());
        scenes.push_scene(assets.load_scn("m01", "1"));
        let mut driver = StoryBattleTrial::default();
        assert!(ui_frame(&ui_manager, |manager| driver
            .update(&mut state, &scenes, manager, 0.)));
        context.context_mut().render();
        assert!(driver.blocked.is_none(), "{:?}", driver.blocked);
        assert_eq!(
            driver
                .active
                .as_ref()
                .unwrap()
                .host
                .commands()
                .battle()
                .opening(),
            opening
        );
        assert_eq!(reward_counts(&state.persistent_state()), expected);
        state
            .persistent_state_mut()
            .record_battle_opening_title(opening, &data);
        assert_eq!(reward_counts(&state.persistent_state()), expected);
        scenes.unload_all_scenes();
    }
}
