use super::SceCommandRolePathTo;
use super::role_show_action::RoleActionWait;
use crate::openpal3::directors::SceneManagerExtensions;
use crate::openpal3::scene::{RoleController, ScnScene};
use crate::scripting::sce::{SceCommand, SceState};

use crosscom::ComRc;
use radiance::comdef::ISceneManager;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandRolePathOut {
    role_id: i32,
    nav_x: i32,
    nav_z: i32,
    flag: i32,
    cmd_path_to: SceCommandRolePathTo,
    native: RoleActionWait,
}

impl SceCommand for SceCommandRolePathOut {
    fn initialize(&mut self, scene_manager: ComRc<ISceneManager>, state: &mut SceState) {
        if state.asset_mgr().game().is_pal3_family() {
            if let Some(entity) = scene_manager.get_resolved_role(state, self.role_id) {
                if let Some(owner) = RoleController::get_role_controller(entity) {
                    // Native SCE 201 uses mode2 only for flag1, sets pending-removal
                    // (role+4f8), and attaches the borrowed wait on any present actor.
                    self.native.attach(owner.clone());
                    if let Some(scn) = scene_manager.scn_scene() {
                        owner.inner::<RoleController>().start_script_path_move(
                            scn.inner::<ScnScene>(),
                            (self.nav_x, self.nav_z),
                            self.flag,
                            true,
                        );
                    }
                }
            }
            return;
        }
        self.cmd_path_to.initialize(scene_manager, state);
    }

    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        ui: &UiManager,
        state: &mut SceState,
        delta_sec: f32,
    ) -> bool {
        if state.asset_mgr().game().is_pal3_family() {
            if state.fast_forward() {
                if let Some(owner) = self.native.owner() {
                    owner
                        .inner::<RoleController>()
                        .fast_forward_script_movement();
                }
                return true;
            }
            return self.native.poll();
        }
        if self
            .cmd_path_to
            .update(scene_manager.clone(), ui, state, delta_sec)
        {
            scene_manager.resolve_role_mut_do(state, self.role_id, |_e, r| r.set_active(false));
            true
        } else {
            false
        }
    }
}

impl SceCommandRolePathOut {
    pub fn new(role_id: i32, nav_x: i32, nav_z: i32, unknown: i32) -> Self {
        Self {
            role_id,
            nav_x,
            nav_z,
            flag: unknown,
            cmd_path_to: SceCommandRolePathTo::new(role_id, nav_x, nav_z, unknown),
            native: RoleActionWait::default(),
        }
    }
}
