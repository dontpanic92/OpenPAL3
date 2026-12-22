use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

use crate::scripting::sce::{SceCommand, SceState};

#[derive(Debug, Clone)]
pub struct SceCommandCombatBoss {
    enemies: [i32; 6],
    waiting: bool,
    error: Option<String>,
}

impl SceCommandCombatBoss {
    pub fn new(a: i32, b: i32, c: i32, d: i32, e: i32, f: i32) -> Self {
        Self {
            enemies: [a, b, c, d, e, f],
            waiting: false,
            error: None,
        }
    }
}

fn enabled(state: &SceState) -> bool {
    state.asset_mgr().game().is_pal3_family() && state.global_state().story_battle().trial_enabled()
}

#[derive(Debug, Clone)]
pub(crate) struct SceCommandCombatStartWolfForm;

impl SceCommand for SceCommandCombatStartWolfForm {
    fn initialize(&mut self, _: ComRc<ISceneManager>, state: &mut SceState) {
        state
            .global_state_mut()
            .story_battle_mut()
            .set_wolf_form_at_battle_start();
    }

    fn update(&mut self, _: ComRc<ISceneManager>, _: &Ui, _: &mut SceState, _: f32) -> bool {
        true
    }
}

impl SceCommand for SceCommandCombatBoss {
    fn blocks_script(&self) -> bool {
        true
    }

    fn initialize(&mut self, _: ComRc<ISceneManager>, state: &mut SceState) {
        if enabled(state) {
            match state.global_state_mut().request_story_battle(self.enemies) {
                Ok(_) => self.waiting = true,
                Err(error) => {
                    state.global_state_mut().set_adv_input_enabled(false);
                    self.error = Some(format!("Cannot request PAL3 combat: {error:?}"));
                }
            }
        }
    }

    fn update(&mut self, _: ComRc<ISceneManager>, ui: &Ui, state: &mut SceState, _: f32) -> bool {
        if let Some(error) = &self.error {
            ui.window("PAL3 combat trial stopped").build(|| {
                ui.text_wrapped(error);
                ui.text_wrapped("Reload a save or restart. The story has not advanced.");
            });
            return false;
        }
        !self.waiting || !state.global_state().story_battle().suspended()
    }
}

#[derive(Debug, Clone, Copy)]
enum Setting {
    MaxRounds(i32),
    MustFail,
    NotGameOver,
}

#[derive(Debug, Clone)]
pub struct SceCommandCombatSetting(Setting);

impl SceCommandCombatSetting {
    pub fn new(rounds: i32) -> Self {
        Self(Setting::MaxRounds(rounds))
    }

    pub fn must_fail() -> Self {
        Self(Setting::MustFail)
    }

    pub fn not_game_over() -> Self {
        Self(Setting::NotGameOver)
    }
}

impl SceCommand for SceCommandCombatSetting {
    fn update(&mut self, _: ComRc<ISceneManager>, _: &Ui, state: &mut SceState, _: f32) -> bool {
        if enabled(state) {
            let lifecycle = state.global_state_mut().story_battle_mut();
            let mut settings = lifecycle.settings();
            match self.0 {
                Setting::MaxRounds(rounds) => settings.max_rounds = rounds,
                Setting::MustFail => settings.must_fail = true,
                Setting::NotGameOver => settings.game_over_enabled = false,
            }
            lifecycle
                .configure(settings)
                .expect("SCE ran during combat");
        }
        true
    }
}
