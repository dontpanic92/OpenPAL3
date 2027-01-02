use crate::{
    openpal3::{
        directors::SceneManagerExtensions,
        scene::{RoleAnimationRepeatMode, RoleController, RoleState},
    },
    scripting::sce::{SceCommand, SceState},
};

use super::role_show_action::RoleActionWait;
use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandRoleEndAction {
    role_id: i32,
    native: RoleActionWait,
}

impl SceCommand for SceCommandRoleEndAction {
    fn initialize(&mut self, scene_manager: ComRc<ISceneManager>, state: &mut SceState) {
        if !state.asset_mgr().game().is_pal3_family() {
            return;
        }
        if let Some(entity) = scene_manager.get_resolved_role(state, self.role_id) {
            if let Some(owner) = RoleController::get_role_controller(entity) {
                owner.inner::<RoleController>().end_script_action();
                self.native.attach(owner);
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
            return self.native.poll();
        }
        scene_manager
            .resolve_role_mut_do(state, self.role_id, |_, rc| {
                // A looping action (`RoleShowAction` mode `-1`) wraps forever and
                // never reaches `Idle`/`AnimationFinished`, so blocking on it here
                // would stall the script permanently. Mirror `RoleShowAction`'s
                // loop short-circuit: unblock immediately and leave the loop
                // playing (keeps the actor's current pose).
                if rc.repeat_mode() == RoleAnimationRepeatMode::Loop {
                    return true;
                }

                if rc.state() == RoleState::AnimationHolding {
                    rc.continue_anim();
                }

                rc.state() == RoleState::Idle || rc.state() == RoleState::AnimationFinished
            })
            .unwrap()
    }
}

impl SceCommandRoleEndAction {
    pub fn new(role_id: i32) -> Self {
        Self {
            role_id,
            native: RoleActionWait::default(),
        }
    }
}
