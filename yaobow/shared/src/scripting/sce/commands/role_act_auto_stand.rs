use crate::{
    openpal3::{directors::SceneManagerExtensions, scene::RoleController},
    scripting::sce::{SceCommand, SceState},
};

use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandRoleActAutoStand {
    role_id: i32,
    auto_play_idle: i32,
}

impl SceCommand for SceCommandRoleActAutoStand {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        scene_manager.resolve_role_mut_do(state, self.role_id, |_e, r| {
            Self::apply(r, self.auto_play_idle);
        });

        true
    }
}

impl SceCommandRoleActAutoStand {
    pub fn new(role_id: i32, auto_play_idle: i32) -> Self {
        Self {
            role_id,
            auto_play_idle,
        }
    }

    pub(crate) fn apply(role: &RoleController, auto_play_idle: i32) {
        role.set_auto_play_idle(auto_play_idle != 0);
    }
}
