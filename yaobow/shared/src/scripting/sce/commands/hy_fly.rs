use crosscom::ComRc;
use radiance::comdef::IEntityExt;
use radiance::comdef::ISceneManager;
use radiance::math::Vec3;
use radiance::radiance::UiManager;

use crate::{
    openpal3::{directors::SceneManagerExtensions, scene::RoleController},
    scripting::sce::{SceCommand, SceState},
};

use super::role_show_action::RoleActionWait;

#[derive(Debug, Clone)]
pub struct SceCommandHyFly {
    position_x: f32,
    position_y: f32,
    position_z: f32,
    native: RoleActionWait,
}

impl SceCommand for SceCommandHyFly {
    fn initialize(&mut self, scene_manager: ComRc<ISceneManager>, state: &mut SceState) {
        if !state.asset_mgr().game().is_pal3_family() {
            return;
        }
        if let Some(entity) = scene_manager.get_resolved_role(state, 5)
            && let Some(owner) = RoleController::get_role_controller(entity)
        {
            owner.inner::<RoleController>().start_hy_flight(Vec3::new(
                self.position_x,
                self.position_y,
                self.position_z,
            ));
            self.native.attach(owner);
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
        let entity = scene_manager.get_resolved_role(state, 5).unwrap();
        let role_controller = RoleController::get_role_controller(entity.clone()).unwrap();
        entity.transform().borrow_mut().set_position(&Vec3::new(
            self.position_x,
            self.position_y,
            self.position_z,
        ));
        role_controller.inner::<RoleController>().idle();
        true
    }
}

impl SceCommandHyFly {
    pub fn new(position_x: f32, position_y: f32, position_z: f32) -> Self {
        Self {
            position_x,
            position_y,
            position_z,
            native: RoleActionWait::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radiance::{comdef::IComponentImpl, scene::CoreEntity};

    #[test]
    fn hy_flight_wait_retains_role_and_skips_its_issue_frame_in_both_titles() {
        for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
            let entity = CoreEntity::create("hy-flight-wait".into(), true);
            let (owner, _) = crate::openpal3::scene::role_action_fixture_for_game(entity, game);
            let role = owner.inner::<RoleController>();
            role.set_active(true);
            let mut command = SceCommandHyFly::new(144., 0., 0.);
            role.start_hy_flight(Vec3::new(144., 0., 0.));
            command.native.attach(owner.clone());
            assert!(!command.native.poll());
            assert!(!command.native.poll());
            role.on_updating(1.);
            assert!(command.native.poll());
        }
    }
}
