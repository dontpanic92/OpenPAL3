use super::role_show_action::RoleActionWait;
use crate::openpal3::directors::SceneManagerExtensions;
use crate::openpal3::scene::{RoleController, ScnScene};
use crate::scripting::sce::{SceCommand, SceState};

use crosscom::ComRc;
use radiance::comdef::IEntityExt;
use radiance::comdef::ISceneManager;
use radiance::math::Vec3;
use radiance::radiance::UiManager;

#[derive(Debug, Clone)]
pub struct SceCommandRoleMoveTo {
    role_id: i32,
    nav_x: f32,
    nav_z: f32,
    unknown: i32,
    native: RoleActionWait,
}

impl SceCommand for SceCommandRoleMoveTo {
    fn initialize(&mut self, scene_manager: ComRc<ISceneManager>, state: &mut SceState) {
        if state.asset_mgr().game().is_pal3_family() {
            if let Some(entity) = scene_manager.get_resolved_role(state, self.role_id) {
                if let Some(owner) = RoleController::get_role_controller(entity) {
                    // Native SCE 214 attaches the borrowed wait on any present actor even
                    // when inactive or same-cell; missing actors advance immediately.
                    self.native.attach(owner.clone());
                    let role = owner.inner::<RoleController>();
                    if let Some(scn) = scene_manager.scn_scene() {
                        if let Some(origin) = scn.inner::<ScnScene>().nav_origin(role.nav_layer()) {
                            role.start_script_grid_move(
                                origin,
                                (self.nav_x as i32, self.nav_z as i32),
                                self.unknown,
                            );
                        }
                    }
                }
            }
            return;
        }
        scene_manager
            .get_resolved_role(state, self.role_id)
            .and_then(|e| {
                let r = RoleController::get_role_controller(e.clone()).unwrap();
                Some(r.inner::<RoleController>().run())
            });
    }

    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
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
        const SPEED: f32 = 175.;

        let role = scene_manager
            .get_resolved_role(state, self.role_id)
            .unwrap();

        let role_controller = RoleController::get_role_controller(role).unwrap();
        let to = {
            let nav_layer = role_controller.inner::<RoleController>().nav_layer();
            let scn = scene_manager.scn_scene().unwrap();
            let s = scn.inner::<ScnScene>();
            s.nav_coord_to_scene_coord(nav_layer, self.nav_x, self.nav_z)
        };

        let role = scene_manager
            .get_resolved_role(state, self.role_id)
            .unwrap();
        let position = role.transform().borrow().position();
        let step = SPEED * delta_sec;
        let remain = Vec3::sub(&to, &position);
        let completed = state.fast_forward() || remain.norm() < step;
        let new_position = if completed {
            to
        } else {
            Vec3::add(
                &position,
                &Vec3::scalar_mul(step, &Vec3::normalized(&remain)),
            )
        };

        role.transform()
            .borrow_mut()
            .look_at(&Vec3::new(to.x, position.y, to.z))
            .set_position(&new_position);
        role_controller
            .inner::<RoleController>()
            .sync_external_position(new_position);

        if completed {
            role_controller.inner::<RoleController>().idle();
        }

        completed
    }
}

impl SceCommandRoleMoveTo {
    pub fn new(role_id: i32, nav_x: i32, nav_z: i32, unknown: i32) -> Self {
        Self {
            role_id,
            nav_x: nav_x as f32,
            nav_z: nav_z as f32,
            unknown,
            native: RoleActionWait::default(),
        }
    }
}
