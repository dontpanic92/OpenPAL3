use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use crate::scripting::sce::{SceCommand, SceState};

use super::ScalarOperand;

#[derive(Debug, Clone)]
pub struct SceCommandCombatBoss {
    enemies: [ScalarOperand; 6],
    music: Option<String>,
    waiting: bool,
    error: Option<String>,
}

impl SceCommandCombatBoss {
    pub fn new(a: i32, b: i32, c: i32, d: i32, e: i32, f: i32) -> Self {
        Self {
            enemies: [a, b, c, d, e, f].map(ScalarOperand::Literal),
            music: None,
            waiting: false,
            error: None,
        }
    }

    pub(crate) fn with_music(enemies: [ScalarOperand; 6], music: String) -> Self {
        Self {
            enemies,
            music: Some(music),
            waiting: false,
            error: None,
        }
    }
}

fn enabled(state: &SceState) -> bool {
    let global = state.global_state();
    state.asset_mgr().game().is_pal3_family()
        && (global.story_battle().trial_enabled() || global.debug_skip_combat())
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

    fn update(&mut self, _: ComRc<ISceneManager>, _: &UiManager, _: &mut SceState, _: f32) -> bool {
        true
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SceCommandCombatStartPeachBeastForm;

impl SceCommand for SceCommandCombatStartPeachBeastForm {
    fn initialize(&mut self, _: ComRc<ISceneManager>, state: &mut SceState) {
        state
            .global_state_mut()
            .story_battle_mut()
            .set_peach_beast_form_at_battle_start();
    }

    fn update(&mut self, _: ComRc<ISceneManager>, _: &UiManager, _: &mut SceState, _: f32) -> bool {
        true
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SceCommandBattleRequestFlag {
    pub second: bool,
    pub value: ScalarOperand,
}

impl SceCommand for SceCommandBattleRequestFlag {
    fn initialize(&mut self, _: ComRc<ISceneManager>, state: &mut SceState) {
        let value = match self.value {
            ScalarOperand::Literal(value) => Some(value),
            ScalarOperand::Variable(var) if var < 0 => {
                state.global_state().persistent_state().get_global(var)
            }
            ScalarOperand::Variable(var) => state.context().get_typed_local(var, 1),
        };
        let Some(value) = value else {
            log::warn!(
                "SCE {}: unresolved integer battle flag operand {:?}",
                176 + u8::from(self.second),
                self.value
            );
            return;
        };
        state
            .global_state_mut()
            .persistent_state_mut()
            .set_battle_request_flag(self.second, value > 0);
    }

    fn update(&mut self, _: ComRc<ISceneManager>, _: &UiManager, _: &mut SceState, _: f32) -> bool {
        true
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SceCommandArmM19Carryover;

impl SceCommand for SceCommandArmM19Carryover {
    fn initialize(&mut self, _: ComRc<ISceneManager>, state: &mut SceState) {
        state
            .global_state_mut()
            .story_battle_mut()
            .arm_m19_carryover();
    }

    fn update(&mut self, _: ComRc<ISceneManager>, _: &UiManager, _: &mut SceState, _: f32) -> bool {
        true
    }
}

impl SceCommand for SceCommandCombatBoss {
    fn blocks_script(&self) -> bool {
        true
    }

    fn initialize(&mut self, _: ComRc<ISceneManager>, state: &mut SceState) {
        if enabled(state) {
            let mut enemies = [0; 6];
            for (slot, operand) in enemies.iter_mut().zip(self.enemies) {
                let value = match operand {
                    ScalarOperand::Literal(value) => Some(value),
                    ScalarOperand::Variable(var) if var < 0 => {
                        state.global_state().persistent_state().get_global(var)
                    }
                    ScalarOperand::Variable(var) => state.context().get_local(var),
                };
                let Some(value) = value else {
                    log::warn!("SCE 195: missing battle enemy operand {operand:?}");
                    return;
                };
                *slot = value;
            }
            let result = if let Some(music) = &self.music {
                state
                    .global_state_mut()
                    .request_story_battle_with_music(enemies, music.clone())
            } else {
                state.global_state_mut().request_story_battle(enemies)
            };
            match result {
                Ok(_) => self.waiting = true,
                Err(error) => {
                    state.global_state_mut().set_adv_input_enabled(false);
                    self.error = Some(format!("Cannot request PAL3 combat: {error:?}"));
                }
            }
        }
    }

    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        ui: &radiance::radiance::UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        if let Some(error) = &self.error {
            ui.with_immediate_window(
                "PAL3 combat trial stopped",
                radiance::ui::ImmediateWindowOptions::default(),
                |imm| {
                    imm.text_wrapped(error);
                    imm.text_wrapped("Reload a save or restart. The story has not advanced.");
                },
            );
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
    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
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
