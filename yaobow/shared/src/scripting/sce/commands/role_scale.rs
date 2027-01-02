use crate::{
    openpal3::{directors::SceneManagerExtensions, scene::RoleController},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandRoleScale {
    role_id: i32,
    scale: f32,
}

impl SceCommandRoleScale {
    pub fn new(role_id: i32, scale: f32) -> Self {
        Self { role_id, scale }
    }
}

impl SceCommand for SceCommandRoleScale {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family()
            && let Some(entity) = scene_manager.get_resolved_role(state, self.role_id)
            && let Some(owner) = RoleController::get_role_controller(entity)
            && !owner
                .inner::<RoleController>()
                .start_script_scale(self.scale)
        {
            log::warn!(
                "PAL3 RoleScale rejected non-finite scale for role {}",
                self.role_id
            );
        }
        true
    }
}

#[derive(Debug, Clone)]
pub struct SceCommandRoleOverlap {
    role_id: i32,
    value: i32,
}

impl SceCommandRoleOverlap {
    pub fn new(role_id: i32, value: i32) -> Self {
        Self { role_id, value }
    }
}

impl SceCommand for SceCommandRoleOverlap {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family()
            && let Some(entity) = scene_manager.get_resolved_role(state, self.role_id)
            && let Some(owner) = RoleController::get_role_controller(entity)
        {
            owner
                .inner::<RoleController>()
                .set_script_overlap(self.value);
        }
        true
    }
}
