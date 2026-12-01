use std::rc::Rc;

use anyhow::{Context, Result, bail};
use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::{IScene, ISceneExt, ISceneManager};

use crate::openpal3::{
    directors::SceneManagerExtensions,
    scene::{RoleController, ScnScene, create_mv3_entity},
    states::global_state::GlobalState,
};

use super::{
    CombatRng,
    arena::{ArenaConfig, BattleArena},
    commands::BattleCommands,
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
    if state.asset_mgr().game() == crate::GameType::PAL3
        && std::env::var("YAOBOW_PAL3_COMBAT_TRIAL").as_deref() == Ok("1")
    {
        state.story_battle_mut().enable_trial();
    }
}

#[derive(Default)]
pub(crate) struct StoryBattleTrial {
    active: Option<ActiveTrial>,
    blocked: Option<String>,
    game_over: bool,
}

struct ActiveTrial {
    id: BattleId,
    host: Box<BattlePresentationHost>,
    adventure: ComRc<IScene>,
    adventure_active: bool,
    terminal: BattleTerminal,
    names: [String; ACTOR_SLOTS],
    result: Option<(BattleOutcome, BattleSettlement)>,
}

impl StoryBattleTrial {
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
            ui.window("PAL3 game over").build(|| {
                ui.text("Defeat");
                ui.text_wrapped("Reload a save or restart to play again.");
            });
            return true;
        }
        if let Some(reason) = &self.blocked {
            ui.window("PAL3 combat trial stopped").build(|| {
                ui.text_wrapped(reason);
                ui.text_wrapped("Reload a save or restart. The story has not advanced.");
            });
            return true;
        }
        if self.active.is_none() {
            let Some(request) = state.story_battle().current().copied() else {
                return false;
            };
            let result = ActiveTrial::prepare(state, scenes, ui, request).and_then(|trial| {
                state
                    .story_battle_mut()
                    .begin(request.id)
                    .map_err(|error| anyhow::anyhow!("Cannot begin battle: {error:?}"))?;
                trial.adventure.set_active(false);
                scenes.push_scene(trial.host.arena().scene.clone());
                trial.host.arena().scene.set_active(true);
                Ok(trial)
            });
            match result {
                Ok(trial) => self.active = Some(trial),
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
            BattleSetup::new(
                persistent.party(),
                persistent.stats(),
                &data,
                request.enemies,
                Opening::Normal,
                CombatRng::new(rand::random()),
                persistent.money(),
            )
            .map_err(|error| anyhow::anyhow!("Unsupported combat setup: {error:?}"))?
        };
        setup.battle.set_must_fail(request.settings.must_fail);
        if request.settings.max_rounds != i32::MAX
            && setup
                .enemy_profiles
                .iter()
                .flatten()
                .any(|profile| profile.spells.iter().any(|&spell| spell != 0))
        {
            bail!("Finite-round caster encounters require native ending cancellation");
        }
        let config = ArenaConfig::load(&assets)?;
        // Trial-only visual limitation: use the authored default terrain map.
        // Native terrain selection and encounter activation remain separate.
        let selection = config.select(scn.name(), scn.sub_name(), 0)?;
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
                let entity = scn
                    .get_role_entity(slot as i32)
                    .context("Missing party model")?;
                let role = RoleController::get_role_controller(entity)
                    .context("Missing party role controller")?;
                (role.inner::<RoleController>().model_name(), "z04")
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
        }
        let mut host = Box::new(BattlePresentationHost::new(
            arena,
            BattleCommands::new(setup.battle),
            entry,
        )?);
        host.enable_trial_casting(&assets)?;
        host.set_max_rounds(request.settings.max_rounds);
        Ok(Self {
            id: request.id,
            host,
            adventure_active: adventure.is_active(),
            adventure,
            terminal: BattleTerminal::new(request.settings),
            names,
            result: None,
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
            let step = self.host.advance(f64::from(delta))?;
            step.play_motion_audio(state)?;
            if let Some(Err(error)) = step.ui_command {
                log::warn!("PAL3 trial command rejected: {error:?}");
            }
            if let Some(reason) = self.host.blocked() {
                bail!("Battle animation stopped: {reason}");
            }
            let signals = TerminalSignals {
                rounds: self.host.commands().rounds(),
                blocking_hit_group: self.host.has_pending_presentations(),
                victory_group_active: false,
                active_presentations: 0,
            };
            if self
                .terminal
                .select(self.host.commands().battle(), signals)
                .is_some()
            {
                self.host.set_turns_allowed(false);
                let outcome = match self.terminal.phase() {
                    TerminalPhase::Victory => BattleOutcome::Victory,
                    TerminalPhase::Defeat => BattleOutcome::Defeat,
                    _ => bail!("Unsupported trial terminal phase"),
                };
                let plan = BattleSettlement::prepare(
                    self.host.commands().battle(),
                    &state.persistent_state(),
                    &state.asset_mgr().stats_data(),
                    outcome,
                    true,
                )
                .map_err(|error| anyhow::anyhow!("Cannot settle combat trial: {error:?}"))?;
                self.result = Some((outcome, plan));
                scene.set_active(false);
            } else {
                self.host
                    .queue_ready_trial_enemies(&state.asset_mgr().stats_data())?;
                self.host.draw_trial_ui(ui, &self.names);
                return Ok(None);
            }
        }
        let (outcome, plan) = self.result.as_ref().unwrap();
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
                confirmed = ui.button("Continue") || ui.is_key_pressed_no_repeat(imgui::Key::Enter);
            });
        if !confirmed {
            return Ok(None);
        }
        // The trial owns a basic result screen, not native group23.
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
        Ok(Some(action))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal3::{
        asset_manager::AssetManager,
        combat::lifecycle::{BattleSettings, StoryBattleLifecycle},
        scene::mechanism_tests::UnusedFactory,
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
    #[ignore = "requires original assets via PAL3_ASSET_PATH; CPU scenes, not GPU rendering"]
    fn shipped_trial_fights_settles_once_and_restores_the_original_scene() {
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

        // A genuine unsupported authored boss must leave the adventure intact.
        let mut rejected = StoryBattleLifecycle::default();
        rejected.request([739, 0, 0, 0, 0, 0], true).unwrap();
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
        let mut finite_cast = StoryBattleLifecycle::default();
        finite_cast
            .configure(BattleSettings {
                max_rounds: 1,
                ..Default::default()
            })
            .unwrap();
        finite_cast.request([706, 0, 0, 0, 0, 0], true).unwrap();
        let error = ActiveTrial::prepare(
            &state,
            &scenes,
            context.frame(),
            *finite_cast.current().unwrap(),
        )
        .err()
        .expect("Finite-round casting must not deadlock paused preparation");
        context.render();
        assert!(error.to_string().contains("Finite-round caster"));
        assert!(adventure.is_active());
        assert!(std::ptr::eq(&*scenes.scene().unwrap(), &*adventure));

        for (enemy, outcome, restore_input, game_over) in [
            (7301, BattleOutcome::Victory, true, true),
            (7301, BattleOutcome::Victory, false, true),
            (706, BattleOutcome::Defeat, true, false),
            (7301, BattleOutcome::Defeat, true, false),
            (7301, BattleOutcome::Defeat, false, true),
        ] {
            *persistent.borrow_mut().stats_mut() = initial_stats.clone();
            if outcome == BattleOutcome::Victory || enemy == 706 {
                for _ in 0..39 {
                    assert!(persistent.borrow_mut().advance_level(0, &data));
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
                    ..Default::default()
                })
                .unwrap();
            state.set_adv_input_enabled(restore_input);
            let before = persistent.borrow().battle_fields();
            let id = state
                .request_story_battle([enemy as i32, 0, 0, 0, 0, 0])
                .unwrap();
            let mut driver = StoryBattleTrial::default();
            assert!(driver.update(&mut state, &scenes, context.frame(), 0.));
            context.render();
            assert!(driver.blocked.is_none(), "{:?}", driver.blocked);
            assert!(!adventure.is_active());
            assert!(!std::ptr::eq(&*scenes.scene().unwrap(), &*adventure));
            let mut attacks = 0;
            let mut enemy_acted = false;
            let initial_enemy_mp = driver
                .active
                .as_ref()
                .unwrap()
                .host
                .commands()
                .battle()
                .actor(5)
                .unwrap()
                .vitals
                .current
                .mp;
            let mut enemy_cast = false;
            for _ in 0..18000 {
                if let Some(active) = &mut driver.active {
                    let enemy_role =
                        RoleController::get_role_controller(active.host.arena().actor(5).unwrap())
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
                        .actor(5)
                        .unwrap()
                        .vitals
                        .current
                        .mp
                        < initial_enemy_mp;
                    if active.result.is_none()
                        && outcome == BattleOutcome::Victory
                        && enemy_acted
                        && active.host.commands().ready_actors().any(|slot| slot == 0)
                        && !active.host.has_pending_presentations()
                    {
                        assert!(active.host.select_source(0));
                        assert!(active.host.select_attack_target(5));
                        attacks += 1;
                    }
                }
                driver.update(&mut state, &scenes, context.frame(), 1. / 60.);
                context.render();
                assert!(driver.blocked.is_none(), "{:?}", driver.blocked);
                scenes.scene().unwrap().update(1. / 60.);
                if driver.active.as_ref().unwrap().result.is_some() {
                    break;
                }
            }
            let active = driver.active.as_ref().unwrap();
            assert_eq!(
                active.result.as_ref().map(|result| result.0),
                Some(outcome),
                "enemy {enemy}"
            );
            assert!(enemy_acted);
            if enemy == 706 {
                assert!(enemy_cast, "B06 never applied its actual AI-selected spell");
            }
            if outcome == BattleOutcome::Victory {
                assert!(attacks > 0);
                assert!(
                    !active
                        .host
                        .commands()
                        .battle()
                        .actor(5)
                        .unwrap()
                        .vitals
                        .enabled
                );
            } else {
                assert_eq!(attacks, 0);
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
            let expected = active.result.as_ref().unwrap().1.report().clone();
            context.io_mut().add_key_event(imgui::Key::Enter, true);
            driver.update(&mut state, &scenes, context.frame(), 1. / 60.);
            context.render();
            assert!(driver.blocked.is_none(), "{:?}", driver.blocked);
            assert!(driver.active.is_none());
            let returned = outcome == BattleOutcome::Victory || !game_over;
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
}
