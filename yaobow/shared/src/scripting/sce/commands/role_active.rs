use crate::{
    openpal3::directors::SceneManagerExtensions,
    scripting::sce::{SceCommand, SceState},
};

use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::ISceneManager;

#[derive(Debug, Clone)]
pub struct SceCommandRoleActive {
    role_id: i32,
    active: i32,
}

impl SceCommand for SceCommandRoleActive {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        #[cfg(target_os = "ps2")]
        if self.active == 0 {
            let role_id = if self.role_id == -1 {
                state.global_state().role_controlled()
            } else {
                self.role_id
            };
            let loaded = scene_manager.scn_scene().is_some_and(|scene| {
                scene
                    .inner::<crate::openpal3::scene::ScnScene>()
                    .get_loaded_role_entity(role_id)
                    .is_some()
            });
            if !loaded {
                return true;
            }
        }
        scene_manager
            .resolve_role_mut_do(state, self.role_id, |_e, r| r.set_active(self.active != 0));
        true
    }
}

impl SceCommandRoleActive {
    pub fn new(role_id: i32, active: i32) -> Self {
        Self { role_id, active }
    }
}
