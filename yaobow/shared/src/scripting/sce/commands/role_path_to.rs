use super::ScalarOperand;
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
pub(crate) struct SceCommandRolePathWithClip {
    clip: String,
    args: [ScalarOperand; 3],
    native: RoleActionWait,
}

impl SceCommandRolePathWithClip {
    pub(crate) fn new(clip: String, args: [ScalarOperand; 3]) -> Self {
        Self {
            clip,
            args,
            native: RoleActionWait::default(),
        }
    }
}

impl SceCommand for SceCommandRolePathWithClip {
    fn initialize(&mut self, scene_manager: ComRc<ISceneManager>, state: &mut SceState) {
        let [Some(z), Some(x), Some(role)] = self.args.map(|operand| match operand {
            ScalarOperand::Literal(value) => Some(value),
            ScalarOperand::Variable(var) if var < 0 => {
                state.global_state().persistent_state().get_global(var)
            }
            ScalarOperand::Variable(var) => state.context().get_local(var),
        }) else {
            log::warn!("SCE 179: unresolved route operands: {:?}", self.args);
            return;
        };
        let role = match role as u16 {
            u16::MAX => -1,
            id => i32::from(id),
        };
        let Some(owner) = scene_manager
            .get_resolved_role(state, role)
            .and_then(RoleController::get_role_controller)
        else {
            log::warn!("SCE 179: role {role} has no controller");
            return;
        };
        if let Some(scn) = scene_manager.scn_scene() {
            owner.inner::<RoleController>().start_script_clip_route(
                scn.inner::<ScnScene>(),
                (x, z),
                &self.clip,
            );
        } else {
            log::warn!("SCE 179: no scene navigation for role {role}");
        }
        self.native.attach(owner);
    }

    fn update(
        &mut self,
        _: ComRc<ISceneManager>,
        _: &UiManager,
        state: &mut SceState,
        _: f32,
    ) -> bool {
        if state.fast_forward() {
            if let Some(owner) = self.native.owner() {
                owner
                    .inner::<RoleController>()
                    .fast_forward_script_movement();
            }
            return true;
        }
        self.native.poll()
    }
}

#[derive(Debug, Clone)]
pub struct SceCommandRolePathTo {
    role_id: i32,
    nav_x: f32,
    nav_z: f32,
    run: i32,
    native: RoleActionWait,
}

impl SceCommand for SceCommandRolePathTo {
    fn initialize(&mut self, scene_manager: ComRc<ISceneManager>, state: &mut SceState) {
        if state.asset_mgr().game().is_pal3_family() {
            if let Some(entity) = scene_manager.get_resolved_role(state, self.role_id) {
                if let Some(owner) = RoleController::get_role_controller(entity) {
                    // Native SCE 20 attaches the borrowed actor wait even when inactive or
                    // the route request leaves work0; missing actors continue immediately.
                    self.native.attach(owner.clone());
                    if let Some(scn) = scene_manager.scn_scene() {
                        owner.inner::<RoleController>().start_script_path_move(
                            scn.inner::<ScnScene>(),
                            (self.nav_x as i32, self.nav_z as i32),
                            self.run,
                            false,
                        );
                    }
                }
            }
            return;
        }
        let _role = scene_manager.resolve_role_mut_do(state, self.role_id, |_e, r| {
            if self.run == 1 {
                r.run();
            } else {
                r.walk();
            }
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
        const WALK_SPEED: f32 = 80.;
        const RUN_SPEED: f32 = 175.;

        let speed = if self.run == 1 { RUN_SPEED } else { WALK_SPEED };
        let role = scene_manager.get_resolved_role(state, self.role_id);

        if role.is_none() {
            return true;
        }
        let role_controller = RoleController::get_role_controller(role.unwrap()).unwrap();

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

        // TODO: WHY?
        if position.x.is_nan() {
            return true;
        }
        let step = speed * delta_sec;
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

        let mut look_at = Vec3::new(to.x, position.y, to.z);
        if self.run == 2 {
            look_at = Vec3::add(&position, &Vec3::sub(&position, &to));
        }

        role.transform()
            .borrow_mut()
            .look_at(&look_at)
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

impl SceCommandRolePathTo {
    pub fn new(role_id: i32, nav_x: i32, nav_z: i32, run: i32) -> Self {
        Self {
            role_id,
            nav_x: nav_x as f32,
            nav_z: nav_z as f32,
            run,
            native: RoleActionWait::default(),
        }
    }
}
