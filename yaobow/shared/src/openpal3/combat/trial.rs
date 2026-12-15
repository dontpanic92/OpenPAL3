use std::rc::Rc;

use anyhow::{Context, Result, bail};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::{IScene, ISceneExt, ISceneManager};

use crate::openpal3::{
    directors::SceneManagerExtensions,
    scene::{ScnScene, create_mv3_entity},
    states::global_state::GlobalState,
};

use super::{
    CombatRng,
    arena::{ArenaConfig, BattleArena, party_battle_model_for_game},
    commands::BattleCommands,
    ending_music::EndingMusicState,
    ending_ui::EndingUiInput,
    lifecycle::{
        BattleId, BattleOutcome, BattleReturn, BattleTerminal, StoryBattleRequest, TerminalPhase,
        TerminalSignals,
    },
    presentation_host::BattlePresentationHost,
    settlement::BattleSettlement,
    setup::BattleSetup,
    timeline::{ACTOR_SLOTS, Opening},
};

pub(crate) fn enable_requested(state: &mut GlobalState) {
    if matches!(
        state.asset_mgr().game(),
        crate::GameType::PAL3 | crate::GameType::PAL3A
    ) && std::env::var("YAOBOW_PAL3_COMBAT_TRIAL").as_deref() == Ok("1")
    {
        state.story_battle_mut().enable_trial();
    }
}

#[derive(Default)]
pub(crate) struct StoryBattleTrial {
    active: Option<ActiveTrial>,
    blocked: Option<String>,
    game_over: bool,
    ui_skin: Option<Rc<super::ui_skin::BattleUiSkin>>,
    ui_error: Option<String>,
}

struct ActiveTrial {
    id: BattleId,
    host: Box<BattlePresentationHost>,
    adventure: ComRc<IScene>,
    adventure_active: bool,
    terminal: BattleTerminal,
    names: [String; ACTOR_SLOTS],
    result: Option<(BattleOutcome, BattleSettlement)>,
    result_ui: Option<super::trial_result::TrialResultUi>,
}

impl StoryBattleTrial {
    pub(crate) fn install_ui(
        &mut self,
        assets: &crate::openpal3::asset_manager::AssetManager,
        uploader: &radiance_scripting::services::sprite::SpriteUploader,
        textures: Rc<std::cell::RefCell<dyn radiance_scripting::TextureResolver>>,
    ) {
        self.ui_skin = None;
        self.ui_error = None;
        match super::ui_skin::BattleUiSkin::load(assets, uploader, textures) {
            Ok(skin) => self.ui_skin = Some(Rc::new(skin)),
            Err(error) => self.ui_error = Some(format!("Cannot load combat UI: {error:#}")),
        }
    }

    /// True also on the return frame: exploration and SCE resume next frame,
    /// never underneath the final battle UI or its consumed confirmation click.
    pub fn update(
        &mut self,
        state: &mut GlobalState,
        scenes: &ComRc<ISceneManager>,
        ui: &Ui,
        delta: f32,
    ) -> bool {
        if self.game_over {
            ui.window("PAL3 game over")
                .size([360., 140.], imgui::Condition::FirstUseEver)
                .build(|| {
                    ui.text("Defeat");
                    ui.text_wrapped("Reload a save or restart to play again.");
                });
            return true;
        }
        if let Some(reason) = &self.blocked {
            ui.window("PAL3 combat trial stopped")
                .size([480., 180.], imgui::Condition::FirstUseEver)
                .build(|| {
                    ui.text_wrapped(reason);
                    ui.text_wrapped("Reload a save or restart. The story has not advanced.");
                });
            return true;
        }
        if self.active.is_none() {
            let Some(request) = state.story_battle().current().copied() else {
                return false;
            };
            if let Some(error) = &self.ui_error {
                self.stop(state, scenes, anyhow::anyhow!(error.clone()));
                return true;
            }
            let result = ActiveTrial::prepare(state, scenes, ui, request).and_then(|mut trial| {
                if let Some(skin) = &self.ui_skin {
                    trial.result_ui = Some(skin.result_presentation());
                    trial.host.set_ui_skin(skin.clone(), &trial.names)?;
                }
                state
                    .story_battle_mut()
                    .begin(request.id)
                    .map_err(|error| anyhow::anyhow!("Cannot begin battle: {error:?}"))?;
                trial.adventure.set_active(false);
                scenes.push_scene(trial.host.arena().scene.clone());
                trial.host.arena().scene.set_active(false);
                Ok(trial)
            });
            match result {
                Ok(trial) => {
                    log::info!(
                        "PAL3 combat trial started: {:?}, enemies={:?}",
                        request.id,
                        request.enemies
                    );
                    self.active = Some(trial);
                }
                Err(error) => self.stop(state, scenes, error),
            }
            return true;
        }
        state.update(delta);
        let result = self
            .active
            .as_mut()
            .unwrap()
            .advance(state, scenes, ui, delta);
        match result {
            Ok(Some(action)) => {
                self.game_over = action == BattleReturn::GameOver;
                self.active = None;
            }
            Ok(None) => {}
            Err(error) => self.stop(state, scenes, error),
        }
        true
    }

    fn stop(
        &mut self,
        state: &mut GlobalState,
        scenes: &ComRc<ISceneManager>,
        error: anyhow::Error,
    ) {
        let reason = format!("{error:#}");
        log::error!("PAL3 combat trial stopped: {reason}");
        self.blocked = Some(reason);
        state.stop_combat_travel_sounds();
        if let Some(scene) = scenes.scene() {
            scene.set_active(false);
        }
    }
}

impl ActiveTrial {
    fn prepare(
        state: &GlobalState,
        scenes: &ComRc<ISceneManager>,
        ui: &Ui,
        request: StoryBattleRequest,
    ) -> Result<Self> {
        if request.enemies.iter().all(Option::is_none) {
            bail!("The combat trial requires an authored enemy formation");
        }
        if request.settings.must_fail && request.settings.max_rounds != i32::MAX {
            bail!("Must-fail round-limit handoff is not supported by the combat trial");
        }
        let adventure = scenes.scene().context("Missing adventure scene")?;
        let component = scenes.scn_scene().context("Missing adventure SCN")?;
        let scn = component.inner::<ScnScene>();
        let assets = state.asset_mgr();
        let data = assets.stats_data();
        let mut setup = {
            let persistent = state.persistent_state();
            let mut setup = BattleSetup::new(
                persistent.party(),
                persistent.stats(),
                persistent.magic(),
                &data,
                request.enemies,
                Opening::Normal,
                // Asset fixtures need reproducible outcomes; live battles stay random.
                CombatRng::new(if cfg!(test) { 6 } else { rand::random() }),
                persistent.money(),
            )
            .map_err(|error| anyhow::anyhow!("Unsupported combat setup: {error:?}"))?;
            let favor = persistent.battle_fields().favor;
            for (role, value) in favor.into_iter().enumerate() {
                setup.battle.set_actor_favor(role, value);
            }
            setup
        };
        let action_clips = super::action_clips::CombatActionClips::for_game(assets.game());
        setup.battle.set_game(assets.game());
        setup.battle.set_must_fail(request.settings.must_fail);
        let config = ArenaConfig::load(&assets)?;
        let terrain = scn.combat_terrain_at_role(state.role_controlled());
        let selection = config.select(scn.name(), scn.sub_name(), terrain)?;
        let [width, height] = ui.io().display_size;
        let (mut arena, entry) = BattleArena::load_ordinary_entry(
            &assets,
            &config,
            selection,
            &setup.formation_slots,
            width / height,
        )?;
        let mut names = std::array::from_fn(|_| String::new());
        for (slot, name) in names.iter_mut().enumerate() {
            let Some(actor) = setup.battle.actor(slot) else {
                continue;
            };
            let (model, idle) = if slot < 5 {
                (
                    party_battle_model_for_game(assets.game(), slot)
                        .context("Missing party battle model")?
                        .to_owned(),
                    action_clips.pre_attack,
                )
            } else {
                (
                    data.combat_role(actor.role_id.unwrap())
                        .unwrap()
                        .model
                        .clone(),
                    "z1",
                )
            };
            *name = model.clone();
            arena.add_actor(
                slot,
                create_mv3_entity(
                    Rc::clone(&assets),
                    &model,
                    idle,
                    format!("trial-battle-{slot}"),
                    true,
                )
                .map_err(|error| anyhow::anyhow!("Cannot load battle actor {model}: {error:?}"))?,
            )?;
            if slot < 5 {
                let weapon = state
                    .persistent_state()
                    .stats()
                    .character(slot as i32)
                    .unwrap()
                    .equipment()[5];
                if let Some(id) = weapon {
                    super::weapons::attach(
                        &assets,
                        &arena.scene,
                        slot,
                        arena.actor(slot).unwrap(),
                        data.item(id)
                            .context("Missing equipped weapon definition")?,
                    )?;
                }
            }
        }
        let mut host = Box::new(BattlePresentationHost::new(
            arena,
            BattleCommands::new(setup.battle),
            entry,
        )?);
        host.enable_trial_casting(&assets)?;
        host.set_inventory(state.persistent_state().inventory().clone());
        host.set_max_rounds(request.settings.max_rounds);
        Ok(Self {
            id: request.id,
            host,
            adventure_active: adventure.is_active(),
            adventure,
            terminal: BattleTerminal::new(request.settings),
            names,
            result: None,
            result_ui: None,
        })
    }

    fn advance(
        &mut self,
        state: &mut GlobalState,
        scenes: &ComRc<ISceneManager>,
        ui: &Ui,
        delta: f32,
    ) -> Result<Option<BattleReturn>> {
        let scene = scenes.scene().context("Battle scene was removed")?;
        if !std::ptr::eq(&*scene, &*self.host.arena().scene) {
            bail!("Battle scene ownership changed");
        }
        if self.result.is_none() {
            scene.set_active(true);
            let step = self
                .host
                .advance_trial(f64::from(delta), &mut self.terminal)?;
            for &item_id in &step.consumed_items {
                state
                    .persistent_state_mut()
                    .inventory_mut()
                    .remove_one(item_id);
            }
            for &(item_id, count) in &step.stolen_items {
                state
                    .persistent_state_mut()
                    .inventory_mut()
                    .add_stack(item_id, count);
            }
            for &item_id in &step.stolen_player_items {
                state
                    .persistent_state_mut()
                    .inventory_mut()
                    .remove_stack(item_id);
            }
            if let Some(turns) = &step.turns {
                for turn in &turns.turns {
                    if let Some((slot, role_id)) = turn.summoned {
                        if let Some(role) = state.asset_mgr().stats_data().combat_role(role_id) {
                            let model = role.model.clone();
                            let entity = create_mv3_entity(
                                state.asset_mgr(),
                                &model,
                                "z1",
                                format!("trial-battle-{slot}"),
                                true,
                            )
                            .map_err(|error| {
                                anyhow::anyhow!("Cannot load summoned actor {model}: {error:?}")
                            })?;
                            self.host.install_summoned_enemy(slot, entity)?;
                            self.names[slot] = model;
                        }
                    }
                }
            }
            for &(slot, role_id) in &step.boss_transforms {
                let data = state.asset_mgr().stats_data();
                if let Some(role) = data.combat_role(role_id) {
                    let model = role.model.clone();
                    let entity = create_mv3_entity(
                        state.asset_mgr(),
                        &model,
                        "z1",
                        format!("trial-battle-{slot}"),
                        true,
                    )
                    .map_err(|error| {
                        anyhow::anyhow!("Cannot load transformed boss {model}: {error:?}")
                    })?;
                    self.host
                        .apply_boss_transform(slot, role_id, &data, entity)?;
                    self.names[slot] = model;
                    // Native `0x4f8fa0 -> 0x511340("z39")`
                    let _ = state.play_combat_sound("z39");
                }
            }
            step.play_motion_audio(state)?;
            if let Some(Err(error)) = step.ui_command {
                log::warn!("PAL3 trial command rejected: {error:?}");
            }
            if let Some(reason) = self.host.blocked() {
                bail!("Battle animation stopped: {reason}");
            }
            if self.terminal.phase() != TerminalPhase::Fighting {
                self.host.set_turns_allowed(false);
                let outcome = match self.terminal.phase() {
                    TerminalPhase::Victory => BattleOutcome::Victory,
                    TerminalPhase::Defeat => BattleOutcome::Defeat,
                    TerminalPhase::Other => BattleOutcome::Other,
                    TerminalPhase::Fighting => unreachable!(),
                };
                let plan = BattleSettlement::prepare(
                    self.host.commands().battle(),
                    &state.persistent_state(),
                    &state.asset_mgr().stats_data(),
                    outcome,
                    true,
                )
                .map_err(|error| anyhow::anyhow!("Cannot settle combat trial: {error:?}"))?;
                let live_ending = if outcome == BattleOutcome::Other {
                    // Native 0x4f7f7c..0x4f7fa9: flee skips Victory/Defeat result UI
                    // and exits once active presentations (the FleeSuccess banner) finish.
                    self.result_ui = None;
                    self.host.draw_trial_ui(ui, &self.names);
                    true
                } else if self.result_ui.is_some() {
                    let report = (outcome == BattleOutcome::Victory).then_some(plan.report());
                    match self.host.begin_ending(
                        &state.asset_mgr(),
                        &self.terminal,
                        report,
                        EndingMusicState::default(),
                    ) {
                        Ok(()) => {
                            self.result_ui = None;
                            self.host.draw_trial_ui(ui, &self.names);
                            true
                        }
                        Err(reason) => {
                            log::info!(
                                "PAL3 combat trial live ending deferred ({reason:#}); using standalone result UI"
                            );
                            if let Some(result_ui) = &mut self.result_ui {
                                result_ui.start(
                                    outcome,
                                    plan.report(),
                                    &state.asset_mgr().stats_data(),
                                )?;
                            }
                            false
                        }
                    }
                } else {
                    false
                };
                self.result = Some((outcome, plan));
                super::weapons::synchronize(&scene);
                scene.set_active(false);
                log::info!(
                    "PAL3 combat trial result staged: {:?}, {outcome:?}; {}",
                    self.id,
                    if live_ending {
                        "live 3D + native UI ending"
                    } else if self.result_ui.is_some() {
                        "native UI presentation"
                    } else {
                        "awaiting confirmation"
                    }
                );
                if live_ending {
                    return Ok(None);
                }
            } else {
                self.host
                    .queue_ready_trial_enemies(&state.asset_mgr().stats_data())?;
                self.host.draw_trial_ui(ui, &self.names);
                self.host.play_ui_audio(state)?;
                if delta > 0. {
                    // Arena playback must share the trial clock, not renderer wall time.
                    scene.update(delta);
                }
                scene.set_active(false);
                return Ok(None);
            }
        }
        let (outcome, plan) = self.result.as_ref().unwrap();
        let confirmed = if *outcome == BattleOutcome::Other {
            scene.set_active(true);
            let step = self
                .host
                .advance_trial(f64::from(delta), &mut self.terminal)?;
            step.play_motion_audio(state)?;
            if let Some(reason) = self.host.blocked() {
                bail!("Battle flee presentation stopped: {reason}");
            }
            self.host.draw_trial_ui(ui, &self.names);
            self.host.play_ui_audio(state)?;
            if delta > 0. {
                scene.update(delta);
            }
            let signals = TerminalSignals {
                rounds: self.host.commands().rounds(),
                blocking_hit_group: false,
                victory_group_active: false,
                active_presentations: i32::from(self.host.flee_banner_active()),
            };
            super::weapons::synchronize(&scene);
            scene.set_active(false);
            self.terminal.finish(signals).is_some()
        } else if self.host.ending().is_some() {
            scene.set_active(true);
            let input = EndingUiInput {
                pressed: ui.is_mouse_clicked(imgui::MouseButton::Left)
                    || ui.is_key_pressed_no_repeat(imgui::Key::Enter)
                    || ui.is_key_pressed_no_repeat(imgui::Key::Space),
                ..Default::default()
            };
            let step = self
                .host
                .advance_with_ending_input(f64::from(delta), input, true)?;
            step.play_motion_audio(state)?;
            if let Some(ending) = &step.ending {
                ending.play_audio(state)?;
            }
            let now = self.host.time();
            let _ = self.host.advance_ending_rows_to(now)?;
            self.host.advance_ending_gauges(delta)?;
            if let Some(reason) = self.host.blocked() {
                bail!("Battle ending stopped: {reason}");
            }
            self.host.draw_trial_ui(ui, &self.names);
            if delta > 0. {
                scene.update(delta);
            }
            let signals = self
                .host
                .ending_terminal_signals()
                .context("Missing ending terminal signals")?;
            super::weapons::synchronize(&scene);
            scene.set_active(false);
            self.terminal.finish(signals).is_some()
        } else if let Some(result_ui) = &mut self.result_ui {
            result_ui.advance_and_draw(state, ui, delta)?
        } else {
            let mut confirmed = false;
            ui.window("PAL3 combat trial result")
                .always_auto_resize(true)
                .build(|| {
                    ui.text(if *outcome == BattleOutcome::Victory {
                        "Victory"
                    } else {
                        "Defeat"
                    });
                    ui.text(format!("Money gained: {}", plan.report().money_gained));
                    for (role, experience) in plan.report().applied_experience.iter().enumerate() {
                        if self.host.commands().battle().actor(role).is_some() {
                            ui.text(format!("{}: +{experience} EXP", self.names[role]));
                        }
                    }
                    for (id, count) in &plan.report().items {
                        ui.text(format!("Item {id}: +{count}"));
                    }
                    confirmed =
                        ui.button("Continue") || ui.is_key_pressed_no_repeat(imgui::Key::Enter);
                });
            confirmed
        };
        if !confirmed {
            return Ok(None);
        }
        // This UI completion does not claim native actor/casting ending parity.
        let (outcome, plan) = self.result.take().unwrap();
        state
            .story_battle_mut()
            .finish_presentation(self.id, outcome)
            .map_err(|error| anyhow::anyhow!("Cannot finish battle: {error:?}"))?;
        state
            .commit_story_battle_settlement(self.id, plan)
            .map_err(|error| anyhow::anyhow!("Cannot commit battle: {error:?}"))?;
        let action = state
            .take_battle_return(self.id)
            .map_err(|error| anyhow::anyhow!("Cannot return from battle: {error:?}"))?
            .context("Battle return already consumed")?;
        if matches!(action, BattleReturn::ContinueStory { .. }) {
            scenes.pop_scene();
            self.adventure.set_active(self.adventure_active);
        }
        log::info!(
            "PAL3 combat trial settled: {:?}, {outcome:?}, return={action:?}",
            self.id
        );
        Ok(Some(action))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        asset_manager::AssetManager,
        combat::lifecycle::{BattleSettings, LifecycleError, StoryBattleLifecycle},
        scene::{RoleController, encounter_owner_fixture, mechanism_tests::UnusedFactory},
        states::{persistent_state::PersistentState, stats::Resource},
    };
    use radiance::{
        audio::{
            AudioCustomDecoderSource, AudioEngine, AudioMemorySource, AudioSource,
            AudioSourceState, Codec,
        },
        scene::DefaultSceneManager,
    };
    use std::cell::RefCell;

    struct SilentAudio;
    struct SilentSource;

    impl AudioEngine for SilentAudio {
        fn create_source(&self) -> Box<dyn AudioMemorySource> {
            Box::new(SilentSource)
        }
        fn create_custom_decoder_source(&self) -> Box<dyn AudioCustomDecoderSource> {
            unreachable!()
        }
    }

    impl AudioSource for SilentSource {
        fn update(&mut self) {}
        fn play(&mut self, _: bool) {}
        fn restart(&mut self) {}
        fn pause(&mut self) {}
        fn resume(&mut self) {}
        fn stop(&mut self) {}
        fn state(&self) -> AudioSourceState {
            AudioSourceState::Stopped
        }
    }

    impl AudioMemorySource for SilentSource {
        fn set_data(&mut self, _: Vec<u8>, _: Codec) {}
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
        let fixture = Fixture(
            std::env::temp_dir().join(format!("yaobow-pal3a-owner-{}", std::process::id(),)),
        );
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
        run_trials(false);
    }

    #[test]
    #[ignore = "requires original assets via PAL3_ASSET_PATH; CPU scenes, not GPU rendering"]
    fn shipped_native_result_groups_preserve_paused_battle_and_settle_once_on_completion() {
        run_trials(true);
    }

    fn run_trials(native_ui: bool) {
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

        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [800., 600.];
        context.fonts().build_rgba32_texture();

        struct Textures;
        impl radiance_scripting::TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let skin = native_ui.then(|| {
            let cache = radiance_scripting::services::texture_cache::ImguiTextureCache::new(
                Rc::new(UnusedFactory),
            );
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
        let error = ActiveTrial::prepare(
            &state,
            &scenes,
            context.frame(),
            *rejected.current().unwrap(),
        )
        .err()
        .expect("Unsupported special boss must not enter trial execution");
        context.render();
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
                BattleOutcome::Victory,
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
                assert!(persistent.borrow_mut().stats_mut().set_resource(
                    0,
                    Resource::Hp,
                    1,
                    &data,
                ));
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
            assert!(driver.update(&mut state, &scenes, context.frame(), 0.));
            context.render();
            assert!(driver.blocked.is_none(), "{:?}", driver.blocked);
            assert!(!adventure.is_active());
            assert!(!std::ptr::eq(&*scenes.scene().unwrap(), &*adventure));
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
                            active.host.queue_enemy_spell_for_test(5, 207);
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
                        let target =
                            (5..ACTOR_SLOTS)
                                .find(|&slot| {
                                    active.host.commands().battle().actor(slot).is_some_and(
                                        |actor| actor.vitals.enabled && actor.vitals.current.hp > 0,
                                    )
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
                driver.update(&mut state, &scenes, context.frame(), 1. / 60.);
                context.render();
                assert!(driver.blocked.is_none(), "{:?}", driver.blocked);
                scenes.scene().unwrap().update(1. / 60.);
                if !checked_pause {
                    let active = driver.active.as_ref().unwrap();
                    let role = RoleController::get_role_controller(
                        active.host.arena().actor(source).unwrap(),
                    )
                    .unwrap();
                    let role = role.inner::<RoleController>();
                    let animation = role.active_animation();
                    let mesh =
                        animation.inner::<radiance::components::mesh::AnimatedMeshComponent>();
                    if role.active_animation_name() == "z01" && !mesh.is_to_end() {
                        for _ in 0..3 {
                            driver.update(&mut state, &scenes, context.frame(), 0.);
                            context.render();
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
                    driver.update(&mut state, &scenes, context.frame(), 1. / 60.);
                    context.render();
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
                } else {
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
                    driver.update(&mut state, &scenes, context.frame(), 0.);
                    context.render();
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
            context.io_mut().add_key_event(imgui::Key::Enter, true);
            driver.update(&mut state, &scenes, context.frame(), 1. / 60.);
            context.render();
            if native_ui {
                assert!(
                    driver.active.is_some(),
                    "One press bypassed the result group"
                );
                assert_eq!(persistent.borrow().battle_fields(), before);
                for _ in 0..1000 {
                    driver.update(&mut state, &scenes, context.frame(), 0.1);
                    context.render();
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
            assert_eq!(
                std::ptr::eq(&*scenes.scene().unwrap(), &*adventure),
                returned
            );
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
            context.io_mut().add_key_event(imgui::Key::Enter, false);
            assert_eq!(
                driver.update(&mut state, &scenes, context.frame(), 1. / 60.),
                !returned
            );
            context.render();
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

        let mut context = imgui::Context::create();
        context.set_ini_filename(None);
        context.io_mut().display_size = [800., 600.];
        context.fonts().build_rgba32_texture();

        struct Textures;
        impl radiance_scripting::TextureResolver for Textures {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                Some(imgui::TextureId::from(id as usize))
            }
        }
        let cache = radiance_scripting::services::texture_cache::ImguiTextureCache::new(Rc::new(
            UnusedFactory,
        ));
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
        assert!(driver.update(&mut state, &scenes, context.frame(), 0.));
        context.render();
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
            driver.update(&mut state, &scenes, context.frame(), 1. / 60.);
            context.render();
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
        context.io_mut().add_key_event(imgui::Key::Enter, true);
        driver.update(&mut state, &scenes, context.frame(), 1. / 60.);
        context.render();
        context.io_mut().add_key_event(imgui::Key::Enter, false);
        for _ in 0..1000 {
            driver.update(&mut state, &scenes, context.frame(), 0.1);
            context.render();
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
}
