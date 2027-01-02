use crate::{
    GameType,
    openpal3::{directors::SceneManagerExtensions, scene::RoleController},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandRoleCtrl {
    role_id: i32,
}

impl SceCommand for SceCommandRoleCtrl {
    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        let game = state.asset_mgr().game();
        let role_id = self.role_id(game);
        if game.is_pal3_family() {
            if let Some(entity) = scene_manager.get_resolved_role(state, role_id)
                && let Some(controller) = RoleController::get_role_controller(entity)
            {
                controller.inner::<RoleController>().select_script_control();
            }
        }
        state.global_state_mut().set_role_controlled(role_id);
        true
    }
}

impl SceCommandRoleCtrl {
    pub fn new(role_id: i32) -> Self {
        Self { role_id }
    }

    fn role_id(&self, game: GameType) -> i32 {
        if game == GameType::PAL3A && self.role_id == 5 {
            2
        } else {
            self.role_id
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_ctrl_keeps_role_ids_except_pal3a_special_role_five() {
        for (game, raw, expected) in [
            (GameType::PAL3, 0, 0),
            (GameType::PAL3, 5, 5),
            (GameType::PAL3A, 0, 0),
            (GameType::PAL3A, 2, 2),
            (GameType::PAL3A, 5, 2),
        ] {
            assert_eq!(SceCommandRoleCtrl::new(raw).role_id(game), expected);
        }
    }
}
