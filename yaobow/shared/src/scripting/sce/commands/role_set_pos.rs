use crate::{
    openpal3::{directors::SceneManagerExtensions, scene::RoleController},
    scripting::sce::{SceCommand, SceState},
};

use crosscom::ComRc;
use radiance::comdef::IEntityExt;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

use super::ScalarOperand;

#[derive(Debug, Clone)]
pub(crate) struct SceCommandRoleSetHeight {
    pub height: ScalarOperand,
    pub role: ScalarOperand,
}

impl SceCommand for SceCommandRoleSetHeight {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        let persistent = state.global_state().persistent_state();
        let scalar = |operand, kind| match operand {
            ScalarOperand::Literal(value) => Some(value),
            ScalarOperand::Variable(var) if var < 0 => persistent.get_global(var),
            ScalarOperand::Variable(var) => state.context().get_typed_local(var, kind),
        };
        let (Some(height), Some(role)) = (scalar(self.height, 2), scalar(self.role, 1)) else {
            log::warn!("SCE 178: unresolved or mistyped height operands: {self:?}");
            return true;
        };
        let height = f32::from_bits(height as u32);
        let role = match role as u16 {
            u16::MAX => -1,
            id => i32::from(id),
        };
        if !height.is_finite() {
            log::warn!("SCE 178: non-finite height for role {role}");
        } else if let Some(controller) = scene_manager
            .get_resolved_role(state, role)
            .and_then(RoleController::get_role_controller)
        {
            controller
                .inner::<RoleController>()
                .set_script_height(height);
        } else {
            log::warn!("SCE 178: role {role} has no controller");
        }
        true
    }
}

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
        _ui: &UiManager,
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
