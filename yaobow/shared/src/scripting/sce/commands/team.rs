use super::role_show_action::RoleActionWait;
use crate::{
    GameType,
    openpal3::{
        directors::SceneManagerExtensions,
        scene::{RoleController, ScnScene},
        states::party::PartyState,
    },
    scripting::sce::{SceCommand, SceState},
};
use crosscom::ComRc;
use radiance::radiance::UiManager;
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
                .inner::<ScnScene>()
                .set_camera_distance(player, distance);
        }
    }

    fn start_formation(
        &mut self,
        game: GameType,
        scene: &ScnScene,
        leader_id: i32,
        party: &PartyState,
    ) {
        let Some(leader) = scene.get_role_entity(leader_id) else {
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
        for role in party.members() {
            if role == leader_id {
                continue;
            }
            let Some(entity) = scene.get_role_entity(role) else {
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
            if self.advanced && self.open {
                target.y = scene.team_ground_height(layer, target);
            }
            if let Err(error) = controller.start_team_movement(target, !self.open) {
                log::warn!("PAL3 TeamOpen/TeamClose role {role}: {error:#}");
                continue;
            }
            let mut wait = RoleActionWait::default();
            wait.attach(owner);
            self.waits.push(wait);
        }
        if self.advanced && !self.waits.is_empty() {
            self.camera = Some((position, scene.camera_distance(position)));
            scene.set_camera_distance(position, 600.);
        }
    }

    fn movements_complete(&mut self) -> bool {
        let mut complete = true;
        for wait in &mut self.waits {
            complete &= wait.poll();
        }
        complete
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
        if let Some(scene) = scene_manager.scn_scene() {
            let global = state.global_state();
            self.start_formation(
                game,
                scene.inner::<ScnScene>(),
                global.role_controlled(),
                global.persistent_state().party(),
            );
        }
    }

    fn update(
        &mut self,
        scene_manager: ComRc<ISceneManager>,
        _ui: &UiManager,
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
        let complete = self.movements_complete();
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
    use crate::openpal3::{
        asset_manager::AssetManager,
        comdef::IRoleController,
        loaders::{nav_loader::NavFile, scn_loader::ScnFile},
        scene::{mechanism_tests::UnusedFactory, role_action_fixture_for_game},
    };
    use radiance::{
        comdef::{IComponent, IComponentImpl},
        scene::{CoreEntity, CoreScene},
    };
    use std::rc::Rc;

    #[test]
    fn team_close_waits_for_field_removal_without_changing_the_roster_or_other_roles() {
        for game in [GameType::PAL3, GameType::PAL3A] {
            for advanced in [false, true] {
                let assets = Rc::new(AssetManager::new_for_game(
                    Rc::new(UnusedFactory),
                    Rc::new(mini_fs::MiniFs::new(true)),
                    game,
                ));
                let root = CoreScene::create();
                let scene = ScnScene::new(
                    root.clone(),
                    &assets,
                    "test",
                    "test",
                    ScnFile {
                        cpk_name: "test".into(),
                        scn_name: "test".into(),
                        scn_base_name: "test".into(),
                        scene_type: 0,
                        is_night: false,
                        skybox_id: 0,
                        roles: vec![],
                        nodes: vec![],
                    },
                    NavFile {
                        version: 1,
                        maps: vec![],
                        unknown2: vec![],
                    },
                );
                let spawn = |id, x, visible| {
                    let entity = CoreEntity::create(format!("ROLE_{id}"), visible);
                    entity
                        .transform()
                        .borrow_mut()
                        .set_position(&Vec3::new(x, 0., 0.));
                    let (owner, _) = role_action_fixture_for_game(entity.clone(), game);
                    entity.add_component(
                        IRoleController::uuid(),
                        owner.query_interface::<IComponent>().unwrap(),
                    );
                    let role = owner.inner::<RoleController>();
                    role.set_native_presence(u32::from(visible));
                    root.add_entity(entity.clone());
                    (entity, owner)
                };
                let (leader, _) = spawn(0, 0., true);
                let (member, member_owner) = spawn(1, 150., true);
                let (bystander, _) = spawn(2, 180., true);
                let (hidden, _) = spawn(3, 210., false);
                let mut party = PartyState::default();
                assert!(party.set_in_team(1, true));
                let formation = party.formation_slot(1);
                let mut close = if advanced {
                    SceCommandTeam::new_advanced(false)
                } else {
                    SceCommandTeam::new(false)
                };
                close.start_formation(game, &scene, 0, &party);

                let role = member_owner.inner::<RoleController>();
                assert!(close.blocks_script());
                assert!(member.visible());
                assert!(!close.movements_complete());
                for _ in 0..180 {
                    role.on_updating(1. / 60.);
                    let complete = close.movements_complete();
                    assert_eq!(member.visible(), !complete);
                    if complete {
                        break;
                    }
                }
                assert!(close.movements_complete(), "{game:?}, advanced={advanced}");
                assert_eq!(role.presence(), 0);
                assert_eq!(party.members().collect::<Vec<_>>(), [0, 1]);
                assert_eq!(party.formation_slot(1), formation);
                assert!(leader.visible() && bystander.visible());
                assert!(!hidden.visible());
                assert_eq!(bystander.transform().borrow().position().x, 180.);

                SceCommandTeam::new(true).start_formation(game, &scene, 0, &party);
                assert!(member.visible());
                assert!(leader.visible() && bystander.visible());
                assert!(!hidden.visible());
            }
        }
    }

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
