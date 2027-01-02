use super::ScalarOperand;
use crate::openpal3::{directors::SceneManagerExtensions, scene::RoleController};
use crate::scripting::sce::{SceCommand, SceState};

use crosscom::ComRc;
use radiance::comdef::IEntityExt;
use radiance::comdef::ISceneManager;
use radiance::math::Vec3;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandRoleFaceRole {
    role_id: i32,
    role_id2: i32,
}

impl SceCommand for SceCommandRoleFaceRole {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let position = scene_manager
            .get_resolved_role(state, self.role_id)
            .and_then(|r| Some(r.transform().borrow().position()));
        let target_position = scene_manager
            .get_resolved_role(state, self.role_id2)
            .and_then(|r| Some(r.transform().borrow().position()));

        if position.is_none() {
            log::error!("Cannot find role {}", self.role_id);
            return true;
        }
        if target_position.is_none() {
            log::error!("Cannot find role {}", self.role_id2);
            return true;
        }

        if let Some(entity) = scene_manager.get_resolved_role(state, self.role_id) {
            entity.transform().borrow_mut().look_at(&Vec3::new(
                target_position.unwrap().x,
                position.unwrap().y,
                target_position.unwrap().z,
            ));
            if let Some(owner) = RoleController::get_role_controller(entity) {
                owner.inner::<RoleController>().reapply_script_scale();
            }
        }
        true
    }
}

impl SceCommandRoleFaceRole {
    pub fn new(role_id: i32, role_id2: i32) -> Self {
        Self { role_id, role_id2 }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SceCommandRoleInteractionFacing(pub ScalarOperand, pub ScalarOperand);

impl SceCommand for SceCommandRoleInteractionFacing {
    fn initialize(&mut self, manager: ComRc<ISceneManager>, state: &mut SceState) {
        let integer = |operand| match operand {
            ScalarOperand::Literal(value) => Some(value),
            ScalarOperand::Variable(var) if var < 0 => {
                state.global_state().persistent_state().get_global(var)
            }
            ScalarOperand::Variable(var) => state.context().get_typed_local(var, 1),
        };
        let (Some(value), Some(selector)) = (integer(self.0), integer(self.1)) else {
            log::debug!("SCE 197: expected integer value and role selector");
            return;
        };
        let role_id = match selector as u16 {
            u16::MAX => -1,
            role => i32::from(role),
        };
        let Some(role) = manager
            .get_resolved_role(state, role_id)
            .and_then(RoleController::get_role_controller)
        else {
            log::debug!("SCE 197: role {role_id} is not loaded");
            return;
        };
        role.inner::<RoleController>().set_interaction_facing(value);
    }

    fn update(&mut self, _: ComRc<ISceneManager>, _: &UiManager, _: &mut SceState, _: f32) -> bool {
        true
    }
}
