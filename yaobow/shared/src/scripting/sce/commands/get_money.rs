use crate::scripting::sce::{SceCommand, SceState};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandGetMoney {
    var: i16,
}

impl SceCommand for SceCommandGetMoney {
    fn update(
        &mut self,
        _scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let native = state.asset_mgr().game().is_pal3_family();
        let money = if native {
            state.global_state().persistent_state().money()
        } else {
            99999
        };
        if native && self.var < 0 {
            state
                .global_state_mut()
                .persistent_state_mut()
                .set_global(self.var, money);
        } else {
            state.context_mut().set_local(self.var, money);
        }
        true
    }
}

impl SceCommandGetMoney {
    pub fn new(var: i16) -> Self {
        Self { var }
    }
}
