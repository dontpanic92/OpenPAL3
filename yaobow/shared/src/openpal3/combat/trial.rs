use std::rc::Rc;

use anyhow::{Context, Result, bail};
use crosscom::ComRc;
use radiance::{
    comdef::{IScene, ISceneExt, ISceneManager},
    radiance::UiManager,
    ui::{ImmediateWindowOptions, UiKey},
};

use crate::openpal3::{
    directors::SceneManagerExtensions,
    loaders::stats::StatsData,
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
    ) && std::env::var("YAOBOW_PAL3_COMBAT_TRIAL").as_deref() != Ok("0")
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
    restore_scene_music: bool,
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

    pub(crate) fn is_game_over(&self) -> bool {
        self.game_over
    }

    /// True also on the return frame: exploration and SCE resume next frame,
    /// never underneath the final battle UI or its consumed confirmation click.
    pub fn update(
        &mut self,
        state: &mut GlobalState,
        scenes: &ComRc<ISceneManager>,
        ui: &UiManager,
        delta: f32,
    ) -> bool {
        if self.game_over {
            return true;
        }
        if let Some(reason) = &self.blocked {
            ui.with_immediate_window(
                "PAL3 combat trial stopped",
                ImmediateWindowOptions {
                    size: Some([480., 180.]),
                    ..Default::default()
                },
                |imm| {
                    imm.text_wrapped(reason);
                    imm.text_wrapped("Reload a save or restart. The story has not advanced.");
                },
            );
            return true;
        }
        if self.active.is_none() {
            let Some(request) = state.story_battle().current().cloned() else {
                return false;
            };
            if state.debug_skip_combat() && request.ordinary_approach.is_none() {
                match Self::skip_scripted_battle(state, &request) {
                    Ok(action) => self.game_over = action == BattleReturn::GameOver,
                    Err(error) => self.stop(state, scenes, error),
                }
                return true;
            }
            if let Some(error) = &self.ui_error {
                self.stop(state, scenes, anyhow::anyhow!(error.clone()));
                return true;
            }
            let result = ActiveTrial::prepare(state, scenes, ui, &request).and_then(|mut trial| {
                if let Some(skin) = &self.ui_skin {
                    trial.result_ui = Some(skin.result_presentation());
                    trial.host.set_ui_skin(skin.clone(), &trial.names)?;
                }
                state
                    .story_battle_mut()
                    .begin(request.id)
                    .map_err(|error| anyhow::anyhow!("Cannot begin battle: {error:?}"))?;
                if request.ordinary_approach.is_some() {
                    let data = state.asset_mgr().stats_data();
                    state.persistent_state_mut().record_battle_opening_title(
                        trial.host.commands().battle().opening(),
                        &data,
                    );
                }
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

    fn skip_scripted_battle(
        state: &mut GlobalState,
        request: &StoryBattleRequest,
    ) -> Result<BattleReturn> {
        let data = state.asset_mgr().stats_data();
        let mut setup = prepare_battle_setup(state, request, &data)?;
        let outcome = if request.settings.must_fail {
            BattleOutcome::Defeat
        } else {
            setup.battle.defeat_enemies_for_debug_settlement();
            BattleOutcome::Victory
        };
        let lifecycle = state.story_battle_mut();
        lifecycle
            .begin(request.id)
            .and_then(|()| lifecycle.finish_presentation(request.id, outcome))
            .map_err(|error| anyhow::anyhow!("Cannot resolve skipped battle: {error:?}"))?;
        state
            .settle_story_battle(request.id, &setup.battle, true)
            .map_err(|error| anyhow::anyhow!("Cannot settle skipped battle: {error:?}"))?;
        state
            .take_battle_return(request.id)
            .map_err(|error| anyhow::anyhow!("Cannot return from skipped battle: {error:?}"))?
            .context("Missing skipped battle return")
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

fn prepare_battle_setup(
    state: &GlobalState,
    request: &StoryBattleRequest,
    data: &StatsData,
) -> Result<BattleSetup> {
    if request.enemies.iter().all(Option::is_none) {
        bail!("The combat trial requires an authored enemy formation");
    }
    let mut setup = {
        let persistent = state.persistent_state();
        // Asset fixtures need reproducible outcomes; live battles stay random.
        let rng = CombatRng::new(if cfg!(test) { 6 } else { rand::random() });
        let mut setup = match request.ordinary_approach {
            Some(approach) => BattleSetup::ordinary(
                persistent.party(),
                persistent.stats(),
                persistent.magic(),
                data,
                request.enemies,
                approach,
                rng,
                persistent.money(),
            ),
            None => BattleSetup::new(
                persistent.party(),
                persistent.stats(),
                persistent.magic(),
                data,
                request.enemies,
                Opening::Normal,
                rng,
                persistent.money(),
            ),
        }
        .map_err(|error| anyhow::anyhow!("Unsupported combat setup: {error:?}"))?;
        if data.game() == crate::GameType::PAL3 {
            setup
                .battle
                .set_magic_sword_cultivation(persistent.sword_cultivation_count());
        }
        let favor = persistent.battle_fields().favor;
        for (role, value) in favor.into_iter().enumerate() {
            setup.battle.set_actor_favor(role, value);
        }
        if persistent.encounter_helpers().refining {
            setup.battle.apply_refining_exp_bonus();
        }
        setup
            .battle
            .set_five_wheel_charges(persistent.five_wheel_charges());
        setup
    };
    setup.battle.set_game(data.game());
    if data.game() == crate::GameType::PAL3A
        && let Some(losses) = request.m19_bonus
        && !setup.battle.apply_m19_carryover(losses)
    {
        bail!("The M19 carryover battle is missing enemy 722");
    }
    Ok(setup)
}

impl ActiveTrial {
    fn prepare(
        state: &mut GlobalState,
        scenes: &ComRc<ISceneManager>,
        ui: &UiManager,
        request: &StoryBattleRequest,
    ) -> Result<Self> {
        let adventure = scenes.scene().context("Missing adventure scene")?;
        let component = scenes.scn_scene().context("Missing adventure SCN")?;
        let scn = component.inner::<ScnScene>();
        let assets = state.asset_mgr();
        let data = assets.stats_data();
        let mut setup = prepare_battle_setup(state, request, &data)?;
        let action_clips = super::action_clips::CombatActionClips::for_game(assets.game());
        if assets.game() == crate::GameType::PAL3A && request.starts_in_wolf_form {
            setup.battle.start_in_wolf_form();
        }
        let peach_beast_opening = assets.game() == crate::GameType::PAL3A
            && request.starts_in_peach_beast_form
            && setup.battle.actor(2).is_some();
        if peach_beast_opening {
            setup.battle.start_in_peach_beast_form();
        }
        setup.battle.set_must_fail(request.settings.must_fail);
        let config = ArenaConfig::load(&assets)?;
        let terrain = scn.combat_terrain_at_role(state.role_controlled());
        let selection = config.select(scn.name(), scn.sub_name(), terrain)?;
        setup
            .battle
            .set_ground_element((selection.element + 1) as u8);
        if request.music.is_none() {
            state.play_combat_bgm(scn.name());
        }
        let [width, height] = ui.frame_input().viewport.size;
        let (mut arena, entry) = BattleArena::load_ordinary_entry(
            &assets,
            &config,
            selection,
            &setup.formation_slots,
            width / height,
        )?;
        // The native arena replaces the light table without resetting the
        // graphics manager's adventure-scene emissive factor.
        let mut lighting = arena.scene.lighting().clone();
        lighting.emissive_scale = adventure.lighting().emissive_scale;
        arena.scene.set_lighting(lighting);
        let mut names = std::array::from_fn(|_| String::new());
        for (slot, name) in names.iter_mut().enumerate() {
            let Some(actor) = setup.battle.actor(slot) else {
                continue;
            };
            let starts_as_wolf = slot == 0 && actor.transformed;
            let starts_as_peach_beast = slot == 2 && peach_beast_opening;
            let (model, idle) = if starts_as_wolf {
                (
                    "107".into(),
                    super::reaction_presentation::idle_clip_with(action_clips, slot, actor),
                )
            } else if starts_as_peach_beast {
                ("106".to_owned(), action_clips.pre_attack)
            } else if slot < 5 {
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
            arena.add_actor_with_opening(
                slot,
                create_mv3_entity(
                    Rc::clone(&assets),
                    &model,
                    idle,
                    format!("trial-battle-{slot}"),
                    true,
                )
                .map_err(|error| anyhow::anyhow!("Cannot load battle actor {model}: {error:?}"))?,
                setup.battle.opening(),
            )?;
            if slot < 5 && !starts_as_wolf && !starts_as_peach_beast {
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
        // Scripted `CombatBoss` battles (`ordinary_approach == None`) forbid fleeing
        // (including flee items via `0x4f1fdf`), whereas ordinary encounters allow it.
        host.set_no_flee(request.ordinary_approach.is_none());
        if let Some(track) = &request.music {
            if !state.play_temporary_bgm(track) {
                log::warn!("Cannot play scripted combat music {track:?}");
            }
        }
        if peach_beast_opening {
            state
                .play_combat_sound("wd014")
                .context("Peach-Beast opening sound")?;
        }
        Ok(Self {
            id: request.id,
            host,
            adventure_active: adventure.is_active(),
            adventure,
            terminal: BattleTerminal::new(request.settings),
            names,
            result: None,
            result_ui: None,
            restore_scene_music: request.music.is_some(),
        })
    }

    fn advance(
        &mut self,
        state: &mut GlobalState,
        scenes: &ComRc<ISceneManager>,
        ui: &UiManager,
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
            self.apply_fighting_step(state, &step)?;
            if self.terminal.phase() != TerminalPhase::Fighting {
                if self.stage_terminal_result(state, &scene, ui)? {
                    return Ok(None);
                }
            } else {
                self.host.draw_trial_ui(ui, &self.names);
                #[cfg(not(vita))]
                if let Some(engine) = state.rendering_engine() {
                    self.host.submit_effect_quads(&mut *engine.borrow_mut())?;
                }
                self.host.play_ui_audio(state)?;
                let scene_delta = delta * self.host.effect_time_scale();
                if scene_delta > 0. {
                    // Arena playback must share the trial clock, not renderer wall time.
                    scene.update(scene_delta);
                }
                scene.set_active(false);
                return Ok(None);
            }
        }
        let outcome = self.result.as_ref().unwrap().0;
        let confirmed = if outcome == BattleOutcome::Other {
            self.advance_flee_ending(state, &scene, ui, delta)?
        } else if self.host.ending().is_some() {
            self.advance_live_ending(state, &scene, ui, delta)?
        } else if let Some(result_ui) = &mut self.result_ui {
            result_ui.advance_and_draw(state, ui, delta)?
        } else {
            let (outcome, plan) = self.result.as_ref().unwrap();
            self.draw_fallback_result_window(ui, *outcome, plan)
        };
        if !confirmed {
            return Ok(None);
        }
        // This UI completion does not claim native actor/casting ending parity.
        let (outcome, plan) = self.result.take().unwrap();
        if state.asset_mgr().game() == crate::GameType::PAL3A {
            state
                .persistent_state_mut()
                .set_five_wheel_charges(self.host.commands().battle().five_wheel_charges());
        }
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
        scenes.pop_scene();
        if matches!(action, BattleReturn::ContinueStory { .. }) {
            self.adventure.set_active(self.adventure_active);
            if self.restore_scene_music {
                // The named PAL3A battle track returns to the scene music selector.
                state.restore_scene_bgm();
            } else {
                state.restore_adventure_bgm();
            }
        }
        log::info!(
            "PAL3 combat trial settled: {:?}, {outcome:?}, return={action:?}",
            self.id
        );
        Ok(Some(action))
    }

    fn apply_fighting_step(
        &mut self,
        state: &mut GlobalState,
        step: &super::presentation_host::PresentationHostStep,
    ) -> Result<()> {
        if step.nimbus_casts != 0 {
            state
                .persistent_state_mut()
                .record_nimbus_casts(step.nimbus_casts);
        }
        for &id in &step.combined_actions {
            state
                .persistent_state_mut()
                .record_combined_action_title(id);
        }
        if let Some(event) = step.wheel_title_event {
            let data = state.asset_mgr().stats_data();
            state
                .persistent_state_mut()
                .record_wheel_title(event, &data);
        }
        if !step.steal_outcomes.is_empty() {
            let data = state.asset_mgr().stats_data();
            state
                .persistent_state_mut()
                .record_steal_titles(&step.steal_outcomes, &data);
        }
        if step.hemostatic_herb_title_uses != 0 {
            let data = state.asset_mgr().stats_data();
            state
                .persistent_state_mut()
                .record_hemostatic_herb_title(step.hemostatic_herb_title_uses, &data);
        }
        if step.spirit_restoring_pill_title_uses != 0 {
            let data = state.asset_mgr().stats_data();
            state
                .persistent_state_mut()
                .record_spirit_restoring_pill_title(step.spirit_restoring_pill_title_uses, &data);
        }
        if step.money_heal_title_targets != 0 {
            let data = state.asset_mgr().stats_data();
            state
                .persistent_state_mut()
                .record_money_heal_title(step.money_heal_title_targets, &data);
        }
        if step.poison_cleanse_title_uses != 0 {
            let data = state.asset_mgr().stats_data();
            state
                .persistent_state_mut()
                .record_poison_cleanse_title(step.poison_cleanse_title_uses, &data);
        }
        if !step.attack_title_events.is_empty() {
            let data = state.asset_mgr().stats_data();
            state
                .persistent_state_mut()
                .record_attack_titles(&step.attack_title_events, &data);
        }
        if step.protect_actions != 0 {
            let data = state.asset_mgr().stats_data();
            state
                .persistent_state_mut()
                .record_protect_title(step.protect_actions, &data);
        }
        if step.low_cash_transactions != 0 {
            let data = state.asset_mgr().stats_data();
            state
                .persistent_state_mut()
                .record_low_cash_title(step.low_cash_transactions, &data);
        }
        if step.role_7412_zero_hp_events != 0 {
            let data = state.asset_mgr().stats_data();
            state
                .persistent_state_mut()
                .record_role_7412_title(step.role_7412_zero_hp_events, &data);
        }
        for cue in self.host.take_effect_bink_cues() {
            if state
                .asset_mgr()
                .try_load_movie_data(&cue.movie_name)
                .is_ok()
            {
                let _ = state.play_movie(&cue.movie_name);
            } else {
                log::warn!(
                    "PAL3 combat CEffBink movie not found in VFS: {} (stem={})",
                    cue.path,
                    cue.movie_name
                );
            }
        }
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
        let is_pal3a = state.asset_mgr().stats_data().game() == crate::GameType::PAL3A;
        for &item_id in &step.stolen_player_items {
            if is_pal3a {
                state
                    .persistent_state_mut()
                    .inventory_mut()
                    .remove_one(item_id);
            } else {
                state
                    .persistent_state_mut()
                    .inventory_mut()
                    .remove_stack(item_id);
            }
        }
        let mut all_summons = Vec::new();
        if let Some(turns) = &step.turns {
            for turn in &turns.turns {
                if let Some(entry) = turn.summoned {
                    all_summons.push(entry);
                }
            }
        }
        all_summons.extend_from_slice(&step.summoned_enemies);
        for (slot, role_id) in all_summons {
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
                self.host
                    .install_summoned_enemy(slot, model.clone(), entity)?;
                self.names[slot] = model;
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
        for &(slot, model) in &step.party_transforms {
            self.apply_party_model(state, slot, model)?;
        }
        step.play_motion_audio(state)?;
        if step.peach_beast_timeout {
            // PAL3A 0x4f3598: the completed human-model swap has its own notified Hermit clear.
            state.play_combat_sound("wd020")?;
        }
        if let Some(Err(error)) = step.ui_command {
            log::warn!("PAL3 trial command rejected: {error:?}");
        }
        if let Some(reason) = self.host.blocked() {
            bail!("Battle animation stopped: {reason}");
        }
        Ok(())
    }

    fn apply_party_model(&mut self, state: &GlobalState, slot: usize, model: &str) -> Result<()> {
        let entity = create_mv3_entity(
            state.asset_mgr(),
            model,
            self.host.commands().battle().action_clips().pre_attack,
            format!("trial-battle-{slot}"),
            true,
        )
        .map_err(|error| {
            anyhow::anyhow!("Cannot load transformed party role {model}: {error:?}")
        })?;
        self.host.apply_party_transform(slot, entity.clone())?;
        let scene = self.host.arena().scene.clone();
        super::weapons::detach(&scene, slot);
        if self
            .host
            .commands()
            .battle()
            .actor(slot)
            .is_some_and(|actor| !actor.transformed)
        {
            let weapon = state
                .persistent_state()
                .stats()
                .character(slot as i32)
                .and_then(|character| character.equipment()[5]);
            if let Some(id) = weapon {
                let data = state.asset_mgr().stats_data();
                if let Some(item) = data.item(id) {
                    super::weapons::attach(&state.asset_mgr(), &scene, slot, entity, item)?;
                }
            }
        }
        self.names[slot] = model.to_owned();
        Ok(())
    }

    fn stage_terminal_result(
        &mut self,
        state: &mut GlobalState,
        scene: &ComRc<IScene>,
        ui: &UiManager,
    ) -> Result<bool> {
        self.host.set_turns_allowed(false);
        let outcome = match self.terminal.phase() {
            TerminalPhase::Victory => BattleOutcome::Victory,
            TerminalPhase::Defeat => BattleOutcome::Defeat,
            TerminalPhase::Other => BattleOutcome::Other,
            TerminalPhase::Fighting => unreachable!(),
        };
        if outcome == BattleOutcome::Victory {
            for (slot, model) in self.host.take_victory_party_reversions() {
                self.apply_party_model(state, slot, model)?;
            }
        }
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
                        result_ui.start(outcome, plan.report(), &state.asset_mgr().stats_data())?;
                    }
                    false
                }
            }
        } else {
            false
        };
        self.result = Some((outcome, plan));
        super::weapons::synchronize(scene);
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
        Ok(live_ending)
    }

    fn advance_flee_ending(
        &mut self,
        state: &mut GlobalState,
        scene: &ComRc<IScene>,
        ui: &UiManager,
        delta: f32,
    ) -> Result<bool> {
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
        super::weapons::synchronize(scene);
        scene.set_active(false);
        Ok(self.terminal.finish(signals).is_some())
    }

    fn advance_live_ending(
        &mut self,
        state: &mut GlobalState,
        scene: &ComRc<IScene>,
        ui: &UiManager,
        delta: f32,
    ) -> Result<bool> {
        scene.set_active(true);
        let frame_input = ui.frame_input();
        let input = EndingUiInput {
            pressed: if self.terminal.phase() == TerminalPhase::Defeat {
                super::ending_ui::defeat_input_pressed(&frame_input)
            } else {
                frame_input.pointer.clicked
                    || frame_input.enter_pressed
                    || frame_input.space_pressed
            },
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
        super::weapons::synchronize(scene);
        scene.set_active(false);
        Ok(self.terminal.finish(signals).is_some())
    }

    fn draw_fallback_result_window(
        &self,
        ui: &UiManager,
        outcome: BattleOutcome,
        plan: &BattleSettlement,
    ) -> bool {
        let mut confirmed = false;
        ui.with_immediate_window(
            "PAL3 combat trial result",
            ImmediateWindowOptions {
                auto_resize: true,
                ..Default::default()
            },
            |imm| {
                imm.text(if outcome == BattleOutcome::Victory {
                    "Victory"
                } else {
                    "Defeat"
                });
                imm.text(format!("Money gained: {}", plan.report().money_gained));
                for (role, experience) in plan.report().applied_experience.iter().enumerate() {
                    if self.host.commands().battle().actor(role).is_some() {
                        imm.text(format!("{}: +{experience} EXP", self.names[role]));
                    }
                }
                for (id, count) in &plan.report().items {
                    imm.text(format!("Item {id}: +{count}"));
                }
                confirmed = imm.button("continue", "Continue")
                    || imm.is_key_pressed_no_repeat(UiKey::Enter);
            },
        );
        confirmed
    }
}

#[cfg(test)]
#[path = "trial_tests.rs"]
mod tests;
