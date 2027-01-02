use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use crate::scripting::sce::{SceCommand, SceState};

#[derive(Debug, Clone, Copy)]
enum ConditionAction {
    SetOperator(i32),
    Clear,
    Not,
}

#[derive(Debug, Clone)]
pub struct SceCommandFop {
    action: ConditionAction,
}

impl SceCommand for SceCommandFop {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let condition = state.fop_state_mut();
        match self.action {
            ConditionAction::SetOperator(op) => condition.set_operation(op),
            ConditionAction::Clear => condition.clear_value(),
            ConditionAction::Not => condition.negate_value(),
        }

        true
    }
}

impl SceCommandFop {
    pub fn new(op: i32) -> Self {
        Self {
            action: ConditionAction::SetOperator(op),
        }
    }

    pub(crate) fn clear() -> Self {
        Self {
            action: ConditionAction::Clear,
        }
    }

    pub(crate) fn negate() -> Self {
        Self {
            action: ConditionAction::Not,
        }
    }
}
