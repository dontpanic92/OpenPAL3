use crate::openpal3::{directors::SceneManagerExtensions, scene::RoleController};
use crate::scripting::sce::{SceCommand, SceState};

use crosscom::ComRc;
use imgui::Ui;
use radiance::comdef::IEntityExt;
use radiance::comdef::ISceneManager;
use radiance::math::Vec3;

#[derive(Debug, Clone)]
pub struct SceCommandRoleFaceRole {
    role_id: i32,
    role_id2: i32,
}

impl SceCommand for SceCommandRoleFaceRole {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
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
