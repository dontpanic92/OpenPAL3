use super::role_show_action::RoleActionWait;
use crate::{
    GameType,
    openpal3::{directors::SceneManagerExtensions, scene::RoleController},
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use imgui::Ui;
use radiance::{
    comdef::{IEntityExt, ISceneManager},
    math::Vec3,
};

#[derive(Debug, Clone)]
pub struct SceCommandTeam {
    open: bool,
    advanced: bool,
    waits: Vec<RoleActionWait>,
    camera: Option<(Vec3, f32)>,
}

impl SceCommandTeam {
    pub fn new(open: bool) -> Self {
        Self {
            open,
            advanced: false,
            waits: Vec::new(),
            camera: None,
        }
    }

    pub fn new_advanced(open: bool) -> Self {
        Self {
            open,
            advanced: true,
            waits: Vec::new(),
            camera: None,
        }
    }

    fn restore_camera(&mut self, scene_manager: &ComRc<ISceneManager>) {
        if let Some((player, distance)) = self.camera.take()
            && let Some(scene) = scene_manager.scn_scene()
        {
            scene
                .inner::<crate::openpal3::scene::ScnScene>()
                .set_camera_distance(player, distance);
        }
    }
}

impl SceCommand for SceCommandTeam {
    fn blocks_script(&self) -> bool {
        true
    }

    fn initialize(&mut self, scene_manager: ComRc<ISceneManager>, state: &mut SceState) {
        let game = state.asset_mgr().game();
        if !game.is_pal3_family() {
            return;
        }
        self.waits.clear();
        self.camera = None;
        let leader_id = state.global_state().role_controlled();
        let Some(leader) = scene_manager.get_resolved_role(state, leader_id) else {
            return;
        };
        let Some(leader_owner) = RoleController::get_role_controller(leader.clone()) else {
            return;
        };
        let leader_role = leader_owner.inner::<RoleController>();
        leader_role.stop_script_work();
        let position = leader.transform().borrow().position();
        let forward = leader_role.horizontal_facing();
        let layer = leader_role.nav_layer();
        let scene = scene_manager.scn_scene();
        let members: Vec<_> = state
            .global_state()
            .persistent_state()
            .party()
            .members()
            .collect();
        for role in members {
            if role == leader_id {
                continue;
            }
            let Some(entity) = scene_manager.get_resolved_role(state, role) else {
                continue;
            };
            let Some(owner) = RoleController::get_role_controller(entity.clone()) else {
                continue;
            };
            let controller = owner.inner::<RoleController>();
            if !self.open && !self.advanced && !controller.is_active() {
                continue;
            }
            controller.set_nav_layer(layer);
            if self.open || self.advanced {
                controller.set_native_presence(1);
                let start = if self.open {
                    Vec3::sub(&position, &Vec3::scalar_mul(12., &forward))
                } else {
                    team_target(game, role, position, forward, 2.)
                };
                entity.transform().borrow_mut().set_position(&start);
                controller.sync_external_position(start);
            }
            let mut target = if self.open {
                team_target(
                    game,
                    role,
                    position,
                    forward,
                    if self.advanced { -3. } else { 1. },
                )
            } else {
                position
            };
            if self.advanced
                && self.open
                && let Some(scene) = &scene
            {
                target.y = scene
                    .inner::<crate::openpal3::scene::ScnScene>()
                    .team_ground_height(layer, target);
            }
            if let Err(error) = controller.start_team_movement(target) {
                log::warn!("PAL3 TeamOpen/TeamClose role {role}: {error:#}");
                continue;
            }
            let mut wait = RoleActionWait::default();
            wait.attach(owner);
            self.waits.push(wait);
        }
        if self.advanced
            && !self.waits.is_empty()
            && let Some(scene) = scene
        {
            let scene = scene.inner::<crate::openpal3::scene::ScnScene>();
            self.camera = Some((position, scene.camera_distance(position)));
            scene.set_camera_distance(position, 600.);
        }
    }

    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &Ui,
        state: &mut SceState,
        _delta_sec: f32,
    ) -> bool {
        if state.fast_forward() {
            for wait in &self.waits {
                if let Some(owner) = wait.owner() {
                    owner
                        .inner::<RoleController>()
                        .fast_forward_script_movement();
                }
            }
            self.restore_camera(&scene_manager);
            return true;
        }
        let mut complete = true;
        for wait in &mut self.waits {
            complete &= wait.poll();
        }
        if complete {
            self.restore_camera(&scene_manager);
        }
        complete
    }
}

fn team_target(game: GameType, role: i32, position: Vec3, forward: Vec3, scale: f32) -> Vec3 {
    let offsets = if game == GameType::PAL3A {
        [
            (45.59, -67.31),
            (-18.37, -62.08),
            (-1.69, -103.67),
            (25., -112.99),
            (25., -152.99),
        ]
    } else {
        [
            (21.59, -37.31),
            (-42.37, -32.08),
            (-25.69, -73.67),
            (28.96, -82.99),
            (28.96, -122.99),
        ]
    };
    let Some(&(x, z)) = offsets.get(role as usize) else {
        return position;
    };
    let right = Vec3::new(-forward.z, 0., forward.x);
    Vec3::add(
        &position,
        &Vec3::add(
            &Vec3::scalar_mul(x * scale, &right),
            &Vec3::scalar_mul(z * scale, &forward),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn team_targets_rotate_native_offsets_around_the_leader() {
        let leader = Vec3::new(200., 10., 300.);
        for (game, expected) in [
            (GameType::PAL3, [-42.37, -32.08]),
            (GameType::PAL3A, [-18.37, -62.08]),
        ] {
            let target = team_target(game, 1, leader, Vec3::FRONT, 1.);
            assert!((target.x - (leader.x + expected[0])).abs() < 0.001);
            assert_eq!(target.y, leader.y);
            assert!((target.z - (leader.z - expected[1])).abs() < 0.001);
            let target = team_target(game, 1, leader, Vec3::EAST, 1.);
            assert!((target.x - (leader.x + expected[1])).abs() < 0.001);
            assert!((target.z - (leader.z + expected[0])).abs() < 0.001);
            let unchanged = team_target(game, -1, leader, Vec3::FRONT, 1.);
            assert_eq!(
                (unchanged.x, unchanged.y, unchanged.z),
                (leader.x, leader.y, leader.z)
            );
            let open = team_target(game, 1, leader, Vec3::FRONT, -3.);
            assert!((open.x - (leader.x - 3. * expected[0])).abs() < 0.001);
            assert!((open.z - (leader.z + 3. * expected[1])).abs() < 0.001);
            let close = team_target(game, 1, leader, Vec3::FRONT, 2.);
            assert!((close.x - (leader.x + 2. * expected[0])).abs() < 0.001);
            assert!((close.z - (leader.z - 2. * expected[1])).abs() < 0.001);
        }
    }
}
