use crate::{
    openpal3::{directors::SceneManagerExtensions, scene::RoleController},
    scripting::sce::{SceCommand, SceState},
};

use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::IEntityExt;
use radiance::comdef::ISceneManager;

#[derive(Debug, Clone)]
pub struct SceCommandRoleSetPos {
    role_id: i32,
    nav_x: i32,
    nav_z: i32,
}

impl SceCommand for SceCommandRoleSetPos {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family() {
            if let Some(entity) = scene_manager.get_resolved_role(state, self.role_id) {
                if let Some(controller) = RoleController::get_role_controller(entity) {
                    if let Some(position) = controller
                        .inner::<RoleController>()
                        .place_script_grid((self.nav_x, self.nav_z))
                    {
                        state
                            .global_state_mut()
                            .persistent_state_mut()
                            .set_position(position);
                    }
                }
            }
            return true;
        }
        let position = {
            let role = scene_manager
                .get_resolved_role(state, self.role_id)
                .unwrap();
            let role_controller = RoleController::get_role_controller(role).unwrap();
            let nav_layer = role_controller.inner::<RoleController>().nav_layer();
            let scn = scene_manager.scn_scene().unwrap();
            let s = scn.inner::<crate::openpal3::scene::ScnScene>();
            s.nav_coord_to_scene_coord(nav_layer, self.nav_x as f32, self.nav_z as f32)
        };

        let role = scene_manager
            .get_resolved_role(state, self.role_id)
            .unwrap();
        role.transform().borrow_mut().set_position(&position);

        state
            .global_state_mut()
            .persistent_state_mut()
            .set_position(position);

        true
    }
}

impl SceCommandRoleSetPos {
    pub fn new(role_id: i32, nav_x: i32, nav_z: i32) -> Self {
        Self {
            role_id,
            nav_x,
            nav_z,
        }
    }
}
