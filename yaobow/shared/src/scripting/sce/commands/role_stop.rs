use crate::{
    openpal3::directors::SceneManagerExtensions,
    scripting::sce::{SceCommand, SceState},
};

use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandRoleStop {
    role_id: i32,
}

impl SceCommand for SceCommandRoleStop {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let native = state.asset_mgr().game().is_pal3_family();
        let stopped = scene_manager.resolve_role_mut_do(state, self.role_id, |_, r| {
            if native {
                r.stop_script_work();
            } else {
                r.idle();
            }
        });
        if !state.asset_mgr().game().is_pal3_family() {
            stopped.unwrap();
        }

        true
    }
}

impl SceCommandRoleStop {
    pub fn new(role_id: i32) -> Self {
        Self { role_id }
    }
}
