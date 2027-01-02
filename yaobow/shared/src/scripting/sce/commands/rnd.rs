use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;
use rand::{Rng, rngs::ThreadRng};

#[derive(Debug, Clone)]
pub struct SceCommandRnd {
    var: i16,
    max_value: i32,
    rng: ThreadRng,
}

impl SceCommand for SceCommandRnd {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let value = self.rng.gen_range(0..self.max_value);
        if self.var < 0 {
            state
                .global_state_mut()
                .persistent_state_mut()
                .set_global(self.var, value)
        } else {
            state.context_mut().set_local(self.var, value)
        }

        true
    }
}

impl SceCommandRnd {
    pub fn new(var: i16, max_value: i32) -> Self {
        Self {
            var,
            max_value,
            rng: rand::thread_rng(),
        }
    }
}
