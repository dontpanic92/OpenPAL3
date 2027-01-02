use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Clone, Debug, Default)]
pub(crate) struct SceCommandGhostHuntEntry {
    requested: bool,
}

impl SceCommand for SceCommandGhostHuntEntry {
    fn blocks_script(&self) -> bool {
        true
    }

    fn update(
        &mut self,
        _scenes: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if self.requested {
            return true;
        }
        // Retail switches modes at 0x408d51 rather than enqueueing a wait task.
        // Yield here so the director can switch scenes before another SCE tick.
        self.requested = true;
        state.request_ghost_hunt_entry();
        false
    }
}
