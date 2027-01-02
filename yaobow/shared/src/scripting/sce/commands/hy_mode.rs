use crate::{
    openpal3::directors::SceneManagerExtensions,
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use super::ScalarOperand;

#[derive(Debug, Clone, Copy)]
pub(crate) struct SceCommandHyMode(pub(crate) ScalarOperand);

impl SceCommand for SceCommandHyMode {
    fn update(
        &mut self,
        manager: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        let mode = match self.0 {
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
            .set_hy_mode(mode);
        if let Some(scene) = manager.scn_scene() {
            scene
                .inner::<crate::openpal3::scene::ScnScene>()
                .apply_hy_mode(mode, state.global_state().persistent_state().hy_work());
        }
        true
    }
}
