use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use crate::{
    openpal3::states::persistent_state::PersistentState,
    scripting::sce::{SceCommand, SceState, vm::SceProcContext},
};

use super::ScalarOperand;

#[derive(Debug, Clone)]
pub(crate) struct SceCommandGetNimbusCasts(pub ScalarOperand);

impl SceCommand for SceCommandGetNimbusCasts {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        self.apply(
            state.context.try_current_proc_context_mut(),
            &mut state.global_state.persistent_state_mut(),
        );
        true
    }
}

impl SceCommandGetNimbusCasts {
    pub(crate) fn apply(
        &self,
        local: Option<&mut SceProcContext>,
        persistent: &mut PersistentState,
    ) {
        let ScalarOperand::Variable(destination) = self.0 else {
            return;
        };
        let count = persistent.nimbus_casts();
        if destination < 0 {
            // Host globals store scalar payloads without native type tags.
            persistent.set_global(destination, count);
        } else if let Some(local) = local
            && local.get_typed_local(destination, 1).is_some()
        {
            local.set_local(destination, count);
        }
    }
}
