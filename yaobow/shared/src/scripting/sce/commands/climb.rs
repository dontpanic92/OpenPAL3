use super::ScalarOperand;
use crate::{
    openpal3::{directors::SceneManagerExtensions, scene::ScnScene},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Clone, Debug)]
pub(crate) struct SceCommandClimb {
    object: ScalarOperand,
    direction: ScalarOperand,
    waiting: bool,
}

impl SceCommandClimb {
    pub(crate) fn new(object: ScalarOperand, direction: ScalarOperand) -> Self {
        Self {
            object,
            direction,
            waiting: false,
        }
    }
}

impl SceCommand for SceCommandClimb {
    fn blocks_script(&self) -> bool {
        true
    }

    fn initialize(&mut self, scene_manager: ComRc<ISceneManager>, state: &mut SceState) {
        let resolve = |operand| match operand {
            ScalarOperand::Literal(value) => Some(value),
            ScalarOperand::Variable(var) => state.context().get_local(var),
        };
        let (Some(object), Some(direction)) = (resolve(self.object), resolve(self.direction))
        else {
            return;
        };
        let Some(player) = scene_manager.get_resolved_role(state, -1) else {
            return;
        };
        if let Some(scene) = scene_manager.scn_scene() {
            self.waiting =
                scene
                    .inner::<ScnScene>()
                    .begin_script_climb(player, object as u16, direction);
        }
        if !self.waiting {
            // Both native callbacks skip the rest of the procedure when setup fails.
            state.context_mut().finish_current_proc();
        }
    }

    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        _state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        !self.waiting
            || !scene_manager
                .scn_scene()
                .is_some_and(|scene| scene.inner::<ScnScene>().climb_in_progress())
    }
}
