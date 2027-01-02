use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use super::ScalarOperand;

#[derive(Debug, Clone, Copy)]
pub(crate) struct SceCommandSwordSkill(pub(crate) ScalarOperand);

impl SceCommand for SceCommandSwordSkill {
    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        if state.asset_mgr().game() != crate::GameType::PAL3 {
            return true;
        }
        let value = match self.0 {
            ScalarOperand::Literal(value) => value,
            ScalarOperand::Variable(var) if var < 0 => state
                .global_state()
                .persistent_state()
                .get_global(var)
                .unwrap_or(0),
            ScalarOperand::Variable(var) => state.context().get_local(var).unwrap_or(0),
        };
        state
            .global_state_mut()
            .persistent_state_mut()
            .set_sword_skill(value != 0);
        true
    }
}
