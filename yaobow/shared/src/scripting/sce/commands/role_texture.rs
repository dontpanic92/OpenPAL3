use crate::{
    openpal3::{directors::SceneManagerExtensions, scene::RoleController},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandSetRoleTexture {
    role: i32,
    texture: String,
}

impl SceCommandSetRoleTexture {
    pub fn new(role: i32, texture: String) -> Self {
        Self { role, texture }
    }
}

impl SceCommand for SceCommandSetRoleTexture {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family()
            && let Some(entity) =
                scene_manager.get_resolved_role(state, i32::from(self.role as u16))
            && let Some(owner) = RoleController::get_role_controller(entity)
        {
            owner
                .inner::<RoleController>()
                .set_script_texture(&self.texture);
        }
        true
    }
}
