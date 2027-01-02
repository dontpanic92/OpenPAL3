use super::ScalarOperand;
use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Clone, Debug)]
pub(crate) struct SceCommandObjNotLoad {
    id: ScalarOperand,
}

impl SceCommandObjNotLoad {
    pub(crate) fn new(id: ScalarOperand) -> Self {
        Self { id }
    }
}

impl SceCommand for SceCommandObjNotLoad {
    fn update(
        &mut self,
        _manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family() {
            let id = match self.id {
                ScalarOperand::Literal(id) => id,
                ScalarOperand::Variable(var) if var < 0 => state
                    .global_state()
                    .persistent_state()
                    .get_global(var)
                    .unwrap_or(0),
                ScalarOperand::Variable(var) => state.context().get_local(var).unwrap_or(0),
            };
            state.skip_object_restore(id);
        }
        true
    }
}
