use crate::scripting::sce::{SceCommand, SceState};

use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use super::ScalarOperand;

#[derive(Debug, Clone)]
pub struct SceCommandScriptRunMode {
    mode: ScalarOperand,
}

impl SceCommand for SceCommandScriptRunMode {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let mode = match self.mode {
            ScalarOperand::Literal(value) => value,
            ScalarOperand::Variable(var) if var < 0 => state
                .global_state()
                .persistent_state()
                .get_global(var)
                .unwrap_or(0),
            ScalarOperand::Variable(var) => state.context().get_local(var).unwrap_or(0),
        };
        state.set_run_mode(mode);
        return true;
    }
}

impl SceCommandScriptRunMode {
    pub fn new(mode: i32) -> Self {
        Self {
            mode: ScalarOperand::Literal(mode),
        }
    }

    pub(crate) fn from_variable(var: i16) -> Self {
        Self {
            mode: ScalarOperand::Variable(var),
        }
    }
}
