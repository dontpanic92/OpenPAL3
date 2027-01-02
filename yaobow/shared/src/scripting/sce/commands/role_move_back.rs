use crosscom::ComRc;
use radiance::comdef::IEntityExt;
use radiance::comdef::ISceneManager;
use radiance::math::Vec3;
use radiance::radiance::UiManager;

use crate::openpal3::directors::SceneManagerExtensions;
use crate::openpal3::scene::RoleController;
use crate::scripting::sce::{SceCommand, SceState};

#[derive(Debug, Clone)]
pub struct SceCommandRoleMoveBack {
    role_id: i32,
    distance: f32,
}

impl SceCommand for SceCommandRoleMoveBack {
    fn initialize(&mut self, scene_manager: ComRc<ISceneManager>, state: &mut SceState) {
        if state.asset_mgr().game().is_pal3_family() {
            if let Some(entity) = scene_manager.get_resolved_role(state, self.role_id) {
                if let Some(owner) = RoleController::get_role_controller(entity) {
                    owner
                        .inner::<RoleController>()
                        .start_script_back_step(self.distance);
                }
            }
        }
    }

    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family() {
            return true;
        }
        scene_manager.resolve_role_mut_do(state, self.role_id, |e, _r| {
            e.transform()
                .borrow_mut()
                .translate_local(&Vec3::new(0., 0., self.distance));
        });
        true
    }
}

impl SceCommandRoleMoveBack {
    pub fn new(role_id: i32, distance: f32) -> Self {
        Self { role_id, distance }
    }
}
