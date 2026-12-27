use super::*;
use crate::openpal3::combat::lifecycle::{BattleOutcome, BattleReturn, StoryBattleLifecycle};
use crate::openpal3::loaders::scn_loader::ScnRole;
use radiance::{
    comdef::IComponent,
    scene::{CoreEntity, CoreScene},
};

fn camera_entry_scene(game: crate::GameType, map: &str, block: &str, scene_type: u32) -> ScnScene {
    field_test_scene(game, map, block, scene_type, vec![])
}

fn field_test_scene(
    game: crate::GameType,
    map: &str,
    block: &str,
    scene_type: u32,
    nodes: Vec<ScnNode>,
) -> ScnScene {
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(super::super::mechanism_tests::UnusedFactory),
        Rc::new(mini_fs::MiniFs::new(true)),
        game,
    ));
    ScnScene::new(
        CoreScene::create(),
        &assets,
        map,
        block,
        ScnFile {
            cpk_name: map.into(),
            scn_name: block.into(),
            scn_base_name: block.into(),
            scene_type,
            is_night: false,
            skybox_id: 0,
            roles: vec![],
            nodes,
        },
        NavFile {
            version: 1,
            maps: vec![],
            unknown2: vec![],
        },
    )
}

#[test]
fn field_ambience_waits_for_activity_radius_and_the_full_interval() {
    use radiance::audio::{AudioMemorySource, AudioSource, AudioSourceState, Codec};

    struct Voice {
        playing: Option<bool>,
    }

    impl AudioSource for Voice {
        fn update(&mut self) {}
        fn play(&mut self, looping: bool) {
            self.playing = Some(looping);
        }
        fn restart(&mut self) {}
        fn pause(&mut self) {}
        fn resume(&mut self) {}
        fn stop(&mut self) {
            self.playing = None;
        }
        fn state(&self) -> AudioSourceState {
            if self.playing.is_some() {
                AudioSourceState::Playing
            } else {
                AudioSourceState::Stopped
            }
        }
    }

    impl AudioMemorySource for Voice {
        fn set_data(&mut self, _: Vec<u8>, _: Codec) {}
    }

    let mut sound = AmbientSound {
        slot: 0,
        position: Vec3::new_zeros(),
        interval: 1.3,
        elapsed: 0.,
        started_loop: false,
        source: Box::new(Voice { playing: None }),
    };
    let edge = Vec3::new(0., 1500., 0.);
    sound.advance(2., edge, false);
    assert_eq!(sound.elapsed, 0.);
    sound.advance(1.3, edge, true);
    assert_eq!(sound.source.state(), AudioSourceState::Stopped);
    sound.advance(0.1, Vec3::new(0., 1501., 0.), true);
    assert_eq!(sound.source.state(), AudioSourceState::Stopped);
    sound.advance(0., edge, true);
    assert_eq!(sound.source.state(), AudioSourceState::Playing);
    assert_eq!(sound.elapsed, 0.);
    sound.advance(10., edge, true);
    assert_eq!(sound.elapsed, 0.);
    assert!(!sound.started_loop);

    sound.source.stop();
    sound.advance(1.3, edge, true);
    assert_eq!(sound.source.state(), AudioSourceState::Stopped);
    sound.advance(0.1, edge, true);
    assert_eq!(sound.source.state(), AudioSourceState::Playing);

    sound.source.stop();
    sound.interval = 0.;
    sound.advance(0., edge, true);
    assert_eq!(sound.source.state(), AudioSourceState::Playing);
    assert!(sound.started_loop);
}

#[test]
fn field_ambience_uses_the_camera_eye_in_pal3_and_orbit_target_in_pal3a() {
    use crate::GameType::{PAL3, PAL3A};

    let target = Vec3::new(10., 20., 30.);
    for (game, expected_override) in [(PAL3, None), (PAL3A, Some([10., 20., 30.]))] {
        let scene = camera_entry_scene(game, "q01", "1", 0);
        scene.initialize_player_camera(target);
        let camera = scene.scene.camera();
        assert!(Vec3::sub(&camera.transform().position(), &target).norm() > 100.);
        assert_eq!(
            camera
                .audio_listener_position()
                .map(|pos| [pos.x, pos.y, pos.z]),
            expected_override
        );
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_field_ambience_uses_authored_cues_and_title_specific_intervals() {
    use crate::{GameType, openpal3::comdef::IScnSceneComponent};

    for (game, env, map, block, cues) in [
        (
            GameType::PAL3,
            "PAL3_ASSET_PATH",
            "q01",
            "xa",
            &[(9, "wc002", 0.), (17, "wa047", 1.3)][..],
        ),
        (
            GameType::PAL3A,
            "PAL3A_ASSET_PATH",
            "m04",
            "1",
            &[(103, "wc006", 0.)][..],
        ),
    ] {
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(super::super::mechanism_tests::UnusedFactory),
            Rc::new(packfs::init_virtual_fs(std::env::var(env).unwrap(), None)),
            game,
        ));
        let root = assets.load_scn(map, block);
        let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
        let component = component.query_interface::<IScnSceneComponent>().unwrap();
        let scene = component.inner::<ScnScene>();
        for &(id, name, interval) in cues {
            let node = scene
                .scn_file
                .nodes
                .iter()
                .find(|node| node.index == id)
                .unwrap();
            assert_ne!(node.active, 0);
            assert_eq!(node.name, name);
            assert!((node.ambient_sound_interval(game).unwrap() - interval).abs() < 1e-6);
            assert!(assets.load_snd_data(name).unwrap().starts_with(b"RIFF"));
        }
    }

    let mut node = super::super::mechanism_tests::node(0, 43, 0);
    node.ladder_nav_coord1.0 = 1250_f32.to_bits() as i32;
    assert_eq!(node.ambient_sound_interval(GameType::PAL3A), Some(1.25));
}

#[test]
fn pal3_family_npc_dispatch_precedes_objects_and_only_falls_through_when_allowed() {
    use crate::GameType::{PAL3, PAL3A};

    for game in [PAL3, PAL3A] {
        let mut trigger = super::super::mechanism_tests::node(3, ScnNodeTypes::AABB_TRIGGER, 0);
        trigger.sce_proc_id = 902;
        let scene = field_test_scene(game, "q05", "1", 0, vec![trigger]);
        add_field_test_role(&scene, 0, Vec3::new_zeros());
        let (npc, controller) = add_field_test_role(&scene, 6, Vec3::new_zeros());
        let role = controller.inner::<RoleController>();
        let position = npc.transform().borrow().position();
        scene.aabb_triggers.borrow_mut().push(SceAabbTrigger {
            aabb_coord1: position,
            aabb_coord2: position,
            sce_proc_id: 902,
        });
        let select = || scene.select_world_interaction(0, &position, 0);

        role.set_proc_id(901);
        assert!(matches!(
            select(),
            Some(WorldInteraction::Npc(_, Some(901)))
        ));
        role.set_script_movement_source(1, 0);
        assert!(match game {
            PAL3A => matches!(select(), Some(WorldInteraction::NpcProcedure(901))),
            _ => matches!(select(), Some(WorldInteraction::Procedure(901))),
        });
        role.set_script_movement_source(2, 0);
        assert!(matches!(select(), Some(WorldInteraction::ConsumedNpc)));
        role.set_native_control_mode(7);
        assert!(matches!(select(), Some(WorldInteraction::Procedure(902))));
        role.set_native_control_mode(0);
        role.set_script_movement_source(0, 0);
        role.set_proc_id(0);
        assert!(matches!(select(), Some(WorldInteraction::ConsumedNpc)));
        role.set_script_movement_source(5, 0);
        match game {
            PAL3A => assert!(matches!(select(), Some(WorldInteraction::Npc(_, None)))),
            _ => assert!(matches!(select(), Some(WorldInteraction::ConsumedNpc))),
        }
        npc.set_visible(false);
        assert!(matches!(select(), Some(WorldInteraction::Procedure(902))));
    }
}

#[test]
fn field_pointer_selects_the_visible_npc_under_the_ray() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let scene = camera_entry_scene(game, "q05", "1", 0);
        let (_, leader) = add_field_test_role(&scene, 0, Vec3::new_zeros());
        let (npc, controller) = add_field_test_role(&scene, 6, Vec3::new(20., 0., 0.));
        let controller = controller.inner::<RoleController>();
        controller.set_proc_id(909);
        controller
            .active_animation()
            .inner::<AnimatedMeshComponent>()
            .set_model_bounds((Vec3::new(-8., 0., -8.), Vec3::new(8., 24., 8.)));
        scene
            .scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(20., 12., 100.))
            .look_at(&Vec3::new(20., 12., 0.));
        let preview = || {
            scene
                .field_pointer(
                    leader.inner::<RoleController>(),
                    ([800., 600.], [400., 300.]),
                )
                .map(|hit| hit.target)
        };
        assert!(matches!(
            preview(),
            Some(FieldPointerTarget::Npc(WorldInteraction::Npc(entity, Some(909))))
                if entity.ptr_value() == npc.ptr_value()
        ));
        scene
            .scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(20., 60., 100.))
            .look_at(&Vec3::new(20., 12., 0.));
        let pointer = ([800., 600.], [400., 300.]);
        let pick = |held| {
            scene
                .field_pointer_with_steering(leader.inner::<RoleController>(), pointer, held)
                .unwrap()
        };
        assert!(matches!(pick(false).target, FieldPointerTarget::Npc(_)));
        assert!(pick(false).hover_steering.is_none());
        let held = pick(true);
        assert!(matches!(held.target, FieldPointerTarget::Npc(_)));
        npc.set_visible(false);
        let FieldPointerTarget::Ground(Some(ground)) = pick(true).target else {
            panic!("the unobstructed ray should hit ground");
        };
        let held_ground = held
            .hover_steering
            .expect("NPC hover must not mask held steering");
        assert_eq!(
            [held_ground.x, held_ground.y, held_ground.z],
            [ground.x, ground.y, ground.z]
        );
        npc.set_visible(true);
        controller.set_script_movement_source(5, 0);
        controller.set_proc_id(0);
        let hit = scene
            .field_pointer(
                leader.inner::<RoleController>(),
                ([800., 600.], [400., 300.]),
            )
            .unwrap();
        if game == crate::GameType::PAL3A {
            assert_eq!(hit.cursor, Some(FieldPointerCursor::Npc));
            assert!(matches!(
                hit.target,
                FieldPointerTarget::Npc(WorldInteraction::Npc(_, None))
            ));
        } else {
            assert_eq!(hit.cursor, None);
            assert!(matches!(
                hit.target,
                FieldPointerTarget::Npc(WorldInteraction::ConsumedNpc)
            ));
        }
        npc.set_visible(false);
        assert!(matches!(preview(), Some(FieldPointerTarget::Ground(_))));
    }
}

#[test]
fn field_pointer_arbitrates_raw_npc_and_object_hits_before_eligibility() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let mut node = super::super::mechanism_tests::node(9, 23, u16::MAX);
        node.position = Vec3::new(0., 0., 95.);
        node.ladder_nav_coord1.1 = 2;
        node.sce_proc_id = 500;
        let mechanism = Mechanism::from_node(&node, game).unwrap();
        let scene = field_test_scene(game, "q05", "1", 0, vec![node]);
        scene.mechanisms.borrow_mut().push(mechanism);
        let object = CoreEntity::create("OBJECT_9".into(), true);
        scene.scene.add_entity(object.clone());
        let (_, leader) = add_field_test_role(&scene, 0, Vec3::new(0., 0., 100.));
        let leader = leader.inner::<RoleController>();
        let (npc, controller) = add_field_test_role(&scene, 6, Vec3::new(0., 0., 80.));
        let controller = controller.inner::<RoleController>();
        controller.set_proc_id(909);
        controller
            .active_animation()
            .inner::<AnimatedMeshComponent>()
            .set_model_bounds((Vec3::new(-8., -12., -8.), Vec3::new(8., 24., 8.)));
        scene
            .scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(0., 12., 0.))
            .look_at(&Vec3::new(0., 12., 100.));
        let pick = || {
            scene
                .field_pointer(leader, ([800., 600.], [400., 300.]))
                .unwrap()
        };
        let move_object = |z| {
            object
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(0., 0., z));
        };
        let move_npc = |y, z| {
            npc.transform()
                .borrow_mut()
                .set_position(&Vec3::new(0., y, z));
        };

        move_object(95.);
        let hit = pick();
        assert_eq!(hit.cursor, Some(FieldPointerCursor::Object));
        assert!(matches!(hit.target, FieldPointerTarget::Object(9)));

        move_object(85.);
        move_npc(20., 95.);
        assert!(matches!(pick().target, FieldPointerTarget::Object(9)));

        move_npc(0., 80.);
        move_object(120.);
        assert!(matches!(pick().target, FieldPointerTarget::Object(9)));

        scene.mechanisms.borrow_mut()[0].active = false;
        let hit = pick();
        assert_eq!(hit.cursor, Some(FieldPointerCursor::Arrow));
        assert!(matches!(hit.target, FieldPointerTarget::Ground(_)));

        scene.mechanisms.borrow_mut()[0].active = true;
        move_object(130.);
        controller.set_script_movement_source(2, 0);
        let hit = pick();
        assert_eq!(hit.cursor, None);
        assert!(matches!(
            hit.target,
            FieldPointerTarget::Npc(WorldInteraction::ConsumedNpc)
        ));

        controller.set_native_control_mode(7);
        assert!(matches!(pick().target, FieldPointerTarget::Object(9)));
    }
}

fn add_field_test_role(
    scene: &ScnScene,
    id: i32,
    position: Vec3,
) -> (
    ComRc<IEntity>,
    ComRc<crate::openpal3::comdef::IRoleController>,
) {
    let entity = CoreEntity::create(format!("ROLE_{id}"), true);
    let (controller, _) = crate::openpal3::scene::role_action_fixture_for_game(
        entity.clone(),
        scene.asset_mgr.game(),
    );
    entity.transform().borrow_mut().set_position(&position);
    entity.add_component(
        crate::openpal3::comdef::IRoleController::uuid(),
        controller.query_interface::<IComponent>().unwrap(),
    );
    scene.scene.add_entity(entity.clone());
    (entity, controller)
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; CPU scenes only"]
fn shipped_pal3_coin_throw_uses_authored_ranking_and_runtime_bounds_separately() {
    use crate::{GameType, openpal3::comdef::IScnSceneComponent};

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(super::super::mechanism_tests::UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
        GameType::PAL3,
    ));
    let root = assets.load_scn("q02", "n05");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    let (slot, node) = scene
        .scn_file
        .nodes
        .iter()
        .enumerate()
        .find(|(_, node)| node.index == 7 && node.node_type == ScnNodeTypes::COIN_THROW)
        .unwrap();
    let midpoint = Vec3::scalar_mul(
        0.5,
        &Vec3::add(&node.aabb_trigger_coord1, &node.aabb_trigger_coord2),
    );
    let position = node.position;
    let (player, owner) = add_field_test_role(scene, 0, position);
    owner.inner::<RoleController>().set_active(true);
    scene.set_mechanism_player(Some((player, 0)));
    let mut state = PersistentState::new(GameType::PAL3.app_name().into());
    let interact = |position, pointer| scene.interact_field_object(0, &position, pointer);
    let starts = |interaction| matches!(interaction, Some(WorldInteraction::CoinThrow(p)) if Vec3::sub(&p, &midpoint).norm2() == 0.);
    scene
        .scene
        .camera_mut()
        .transform_mut()
        .set_position(&Vec3::add(&midpoint, &Vec3::new(0., 0., 100.)))
        .look_at(&midpoint);
    let pointer = || {
        scene
            .field_pointer(
                owner.inner::<RoleController>(),
                ([800., 600.], [400., 300.]),
            )
            .map(|hit| hit.target)
    };
    scene.restore_mechanisms_excluding(&state, &[]);
    assert!(scene.coin_throw_available(slot, node));
    state.set_global(coin_throw::G_BINHUA, 256);
    scene.restore_mechanisms_excluding(&state, &[]);
    assert!(!matches!(pointer(), Some(FieldPointerTarget::Object(7))));
    assert!(!starts(interact(position, Some(7))));
    state.set_global(coin_throw::G_BINHUA, 257);
    scene.restore_mechanisms_excluding(&state, &[]);
    assert!(matches!(pointer(), Some(FieldPointerTarget::Object(7))));
    assert!(starts(interact(position, None)));
    assert!(starts(interact(position, Some(7))));

    let outside = Vec3::add(&midpoint, &Vec3::new(100.01, 0., 0.));
    assert!(
        scene
            .field_node_candidates(0, outside, Some(owner.inner::<RoleController>()))
            .any(|(candidate, distance, radius, _)| candidate.index == 7
                && radius == 1.
                && distance < 10000. + radius * radius)
    );
    assert!(matches!(
        interact(outside, None),
        Some(WorldInteraction::Mechanism)
    ));
    assert!(starts(interact(
        Vec3::add(&midpoint, &Vec3::new(99.99, 0., 0.)),
        Some(7)
    )));

    state.add_money(coin_throw::REWARD_TOTAL);
    for _ in 0..50 {
        assert!(state.pay_coin_throw(coin_throw::Stake::Hundred).is_some());
    }
    scene.restore_mechanisms_excluding(&state, &[]);
    assert!(!starts(interact(position, Some(7))));
}

#[test]
fn pal3a_type20_keyboard_selection_competes_with_existing_field_objects() {
    use super::super::mechanism_tests::node;

    let mut trigger = node(3, ScnNodeTypes::AABB_TRIGGER, 0);
    trigger.position = Vec3::new(30., 0., 0.);
    trigger.sce_proc_id = 5031;
    let mut ladder = node(4, ScnNodeTypes::LADDER, 0);
    ladder.position = Vec3::new(20., 0., 0.);
    ladder.sce_proc_id = 5032;
    let scene = field_test_scene(
        crate::GameType::PAL3A,
        "q07",
        "n04",
        0,
        vec![trigger, ladder],
    );
    let (player, _) = add_field_test_role(&scene, 0, Vec3::new_zeros());
    scene.set_mechanism_player(Some((player.clone(), 0)));

    assert!(matches!(
        scene.select_world_interaction(0, &Vec3::new_zeros(), 0),
        Some(WorldInteraction::Procedure(5032))
    ));
    let position = Vec3::new(30., 0., 0.);
    player.transform().borrow_mut().set_position(&position);
    assert!(matches!(
        scene.select_world_interaction(0, &position, 0),
        Some(WorldInteraction::Procedure(5031))
    ));
}

#[test]
#[ignore = "requires PAL3A_ASSET_PATH; CPU scene only"]
fn shipped_pal3a_q07_type20_keyboard_selection_uses_the_object_origin() {
    use crate::{GameType::PAL3A, openpal3::comdef::IScnSceneComponent};

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(super::super::mechanism_tests::UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        PAL3A,
    ));
    let root = assets.load_scn("q07", "n04");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    for entity in scene.scene.entities() {
        if RoleController::get_role_controller(entity.clone()).is_some() {
            entity.set_visible(false);
        }
    }
    let player = scene.get_role_entity(0).unwrap();
    let controller = RoleController::get_role_controller(player.clone()).unwrap();
    let controller = controller.inner::<RoleController>();
    scene.set_mechanism_player(Some((player.clone(), 0)));

    let near = Vec3::new(1.5, 1., 0.);
    let far = Vec3::new(1.5, 1., 145.);
    let select = |position: Vec3| {
        player.transform().borrow_mut().set_position(&position);
        controller.face_interaction_point(Vec3::new(position.x, position.y, position.z + 1.));
        scene.select_world_interaction(0, &position, 0)
    };
    assert!(matches!(
        select(near),
        Some(WorldInteraction::Procedure(5031))
    ));
    assert_eq!(scene.test_aabb_trigger(&far), Some(5031));
    assert!(select(far).is_none());
}

#[test]
fn pal3_family_field_npc_selection_uses_center_order_and_the_inclusive_radius_cutoff() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let mut scene = camera_entry_scene(game, "q05", "1", 0);
        scene.nav = Rc::new(player_navigation_fixture(
            (0., 0.),
            (0, 0, 0, 0),
            (0, 0, 0, 0),
            0.,
            0,
        ));
        scene.finish_script_initial_navigation();
        let origin = Vec3::new(12., 0., 18.);
        let (_, controller) = add_field_test_role(&scene, 0, origin);
        controller
            .inner::<RoleController>()
            .face_interaction_point(Vec3::new(100., 0., 18.));
        let (first, _) = add_field_test_role(&scene, 6, Vec3::new(78., 0., 18.));
        let (second, second_ctrl) = add_field_test_role(&scene, 7, Vec3::new(60., 0., 18.));
        let pick = || {
            scene
                .select_field_npc(0, &origin, 0)
                .map(|(actor, _)| actor.ptr_value())
        };
        assert_eq!(pick(), Some(second.ptr_value()));
        second_ctrl.inner::<RoleController>().set_nav_layer(1);
        assert_eq!(pick(), Some(first.ptr_value()));
        first
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(78.01, 0., 18.));
        assert_eq!(pick(), None);
    }
}

#[test]
fn pal3_family_field_npc_selection_checks_facing_and_live_nav_outside_the_close_exemption() {
    use crate::GameType::{PAL3, PAL3A};
    use crate::openpal3::scene::ScriptMotionPose;

    for game in [PAL3, PAL3A] {
        let mut scene = camera_entry_scene(game, "q05", "1", 0);
        scene.nav = Rc::new(player_navigation_fixture(
            (0., 0.),
            (0, 0, 0, 0),
            (0, 0, 0, 0),
            0.,
            0,
        ));
        scene.finish_script_initial_navigation();
        let origin = Vec3::new(12., 0., 18.);
        let (_, player) = add_field_test_role(&scene, 0, origin);
        let player = player.inner::<RoleController>();
        let target_pos = Vec3::new(76., 0., 18.);
        let (target, target_ctrl) = add_field_test_role(&scene, 6, target_pos);
        let target_ctrl = target_ctrl.inner::<RoleController>();
        let pick = || {
            scene
                .select_field_npc(0, &origin, 0)
                .map(|(actor, _)| actor.ptr_value())
        };
        player.face_interaction_point(Vec3::new(0., 0., 18.));
        assert_eq!(pick().is_some(), game == PAL3A);

        if game == PAL3A {
            target_ctrl.set_script_pose(ScriptMotionPose {
                physical: Vec3::new(76., 33., 18.),
                ground: target_pos,
                logical: target_pos,
                previous: target_pos,
            });
        }
        assert_eq!(pick(), None);
        player.face_interaction_point(target_pos);
        assert_eq!(pick(), Some(target.ptr_value()));
        let mut clearances = vec![3; 16 * 16];
        clearances[16 + 3] = 0;
        scene
            .script_mutable_navigation_mut()
            .unwrap()
            .sync_layer_clearances(0, &clearances);
        assert_eq!(pick(), None);
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; CPU scene only"]
fn shipped_q01_innkeeper_field_selection_respects_the_counter() {
    use crate::openpal3::comdef::IScnSceneComponent;

    let assets = Rc::new(AssetManager::new(
        Rc::new(super::super::mechanism_tests::UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let root = assets.load_scn("q01", "xn01a");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    let leader = scene.get_role_entity(0).unwrap();
    let controller = RoleController::get_role_controller(leader.clone()).unwrap();
    let controller = controller.inner::<RoleController>();
    let innkeeper = scene.get_scene_npc(13).unwrap();
    let counter = innkeeper.transform().borrow().position();
    assert!(innkeeper.visible());

    for (position, facing_toward, expected) in [
        (Vec3::new(114.95, counter.y, -23.12), true, false),
        (
            Vec3::new(counter.x, counter.y, counter.z - 12.),
            false,
            true,
        ),
        (Vec3::new(74., counter.y, -140.), true, true),
        (Vec3::new(74., counter.y, -140.), false, false),
    ] {
        leader.transform().borrow_mut().set_position(&position);
        controller.face_interaction_point(if facing_toward {
            counter
        } else {
            Vec3::new(
                2. * position.x - counter.x,
                position.y,
                2. * position.z - counter.z,
            )
        });
        let picked_innkeeper = scene
            .select_field_npc(0, &position, 0)
            .is_some_and(|(npc, proc)| npc.ptr_value() == innkeeper.ptr_value() && proc == 1415);
        assert_eq!(picked_innkeeper, expected, "{position:?}");
    }
}

#[test]
fn map_entry_camera_applies_mirrored_orbit_only_to_the_retail_m19_blocks() {
    use crate::GameType::{PAL3, PAL3A};

    let player = Vec3::new(130., 21., -35.);
    for (game, map, block, kind, preset) in [
        (PAL3A, "M19", "5A", 2, 2),
        (PAL3A, "m19", "5h", 2, 2),
        (PAL3A, "m19", "6a", 2, 2),
        (PAL3A, "m19", "6n", 2, 2),
        (PAL3A, "m19", "7", 2, 2),
        (PAL3A, "m19", "8", 2, 2),
        (PAL3A, "m19", "5i", 2, 0),
        (PAL3A, "m19", "6o", 2, 0),
        (PAL3A, "m19", "6aa", 2, 0),
        (PAL3A, "m19", "4", 2, 0),
        (PAL3A, "m19", "5", 1, 1),
        (PAL3A, "m19", "5a", 1, 1),
        (PAL3A, "m19", "5a", 0, 0),
        (PAL3A, "m18", "5a", 2, 0),
        (PAL3, "m19", "5a", 2, 0),
    ] {
        let scene = camera_entry_scene(game, map, block, kind);
        let eye = || scene.scene.camera().transform().position();
        scene.initialize_scene_camera(player, false, None);
        let expected = match preset {
            2 => Vec3::new(355.5, 229.4, 542.5),
            1 => Vec3::new(-355.5, 261.4, 542.5),
            _ => Vec3::new(784.7, 578.3, 598.8),
        };
        assert!(
            Vec3::sub(&Vec3::sub(&eye(), &player), &expected).norm() < 0.15,
            "{game:?} {map}/{block}: {:?}",
            Vec3::sub(&eye(), &player)
        );
        assert_eq!(scene.camera_horizontal_direction().is_some(), preset == 2);

        let entry_eye = eye();
        let moved = Vec3::new(300., 200., 100.);
        scene.update_player_camera(moved, 0.25, 1.);
        assert_eq!(Vec3::sub(&eye(), &entry_eye).norm(), 0.);
    }
}

#[test]
fn map_entry_camera_copies_the_published_forward_then_clears_it_on_exit() {
    let player = Vec3::new(120., 50., -200.);
    let scene = camera_entry_scene(crate::GameType::PAL3A, "m19", "8", 2);
    scene.initialize_scene_camera(player, true, Some((1., 0.)));
    let eye = || scene.scene.camera().transform().position();
    let entry = eye();
    assert!(entry.x < player.x && (entry.z - player.z).abs() < 0.001);
    let (x, z) = scene.camera_horizontal_direction().unwrap();
    assert!((x - (player.x - entry.x) / 688.).abs() < 0.0001);
    assert_eq!(z, 0.);
    scene.update_player_camera(player, 0.25, 1.);
    assert!((eye().z - player.z).abs() < 0.001);

    let next = camera_entry_scene(crate::GameType::PAL3A, "m19", "4", 2);
    let next_eye = || next.scene.camera().transform().position();
    next.initialize_scene_camera(player, true, scene.camera_horizontal_direction());
    assert!((next_eye().z - player.z).abs() < 0.001);
    assert!(next.camera_horizontal_direction().is_none());
    next.update_player_camera(player, 0.25, 0.);
    assert!((next_eye().z - player.z - 598.8).abs() < 0.15);
}

#[test]
#[ignore = "requires local retail PAL3 and PAL3A assets; CPU scenes only"]
fn shipped_town_patrol_positions_reach_the_render_transform() {
    use crate::openpal3::comdef::IScnSceneComponent;

    for (game, env, map, block, id) in [
        (crate::GameType::PAL3, "PAL3_ASSET_PATH", "q01", "b", 38),
        (crate::GameType::PAL3A, "PAL3A_ASSET_PATH", "q05", "q05", 48),
    ] {
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(super::super::mechanism_tests::UnusedFactory),
            Rc::new(packfs::init_virtual_fs(std::env::var(env).unwrap(), None)),
            game,
        ));
        let root = assets.load_scn(map, block);
        root.load();
        let component = root
            .get_component(IScnSceneComponent::uuid())
            .unwrap()
            .query_interface::<IScnSceneComponent>()
            .unwrap();
        let scene = component.inner::<ScnScene>();
        let entity = scene.get_role_entity(id).unwrap();
        for _ in 0..250 {
            scene.step_ambient_patrols(1. / 60.);
            root.update(1. / 60.);
        }
        let start = entity.world_transform().position();
        for _ in 0..4 {
            scene.step_ambient_patrols(1. / 60.);
            root.update(1. / 60.);
            assert!(
                Vec3::sub(
                    &entity.world_transform().position(),
                    &entity.transform().borrow().position()
                )
                .norm2()
                    < 0.0001,
                "{game:?} {map}/{block} role {id} did not publish its patrol position"
            );
        }
        let moved = Vec3::sub(&entity.world_transform().position(), &start);
        assert!(moved.x.hypot(moved.z) > 1., "{game:?} {map}/{block}");
        root.unload();
    }
}

#[test]
fn hy_follow_requires_the_target_to_be_present_without_clearing_role_presence() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (scene, _) = fixture(game);
        let target_id = super::super::role_controller::hy_follow_target_role(game);
        let spawn = |id| {
            let entity = CoreEntity::create(format!("ROLE_{id}"), true);
            let (controller, _) = super::super::role_action_fixture_for_game(entity.clone(), game);
            entity.add_component(
                IRoleController::uuid(),
                controller.query_interface::<IComponent>().unwrap(),
            );
            scene.scene.add_entity(entity.clone());
            (entity, controller)
        };
        let (hy, hy_controller) = spawn(5);
        let (_, target_controller) = spawn(target_id);
        let target = target_controller.inner::<RoleController>();
        target.set_native_presence(0);

        scene.apply_hy_mode(1, true);
        assert!(!hy.visible());
        assert_eq!(hy_controller.inner::<RoleController>().presence(), 1);
        let start = hy.transform().borrow().position();
        scene.update_hy_follow(0.25);
        assert_eq!(
            Vec3::sub(&hy.transform().borrow().position(), &start).norm2(),
            0.
        );

        target.set_native_presence(1);
        scene.update_hy_follow(0.25);
        assert!(hy.visible());
        assert!(hy.transform().borrow().position().y > start.y);

        target.set_native_presence(0);
        scene.update_hy_follow(0.25);
        assert!(!hy.visible());
        scene.apply_hy_mode(2, true);
        assert!(hy.visible());
        scene.update_hy_follow(0.25);
        assert!(hy.visible());
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; CPU scene only"]
fn shipped_q05_cutscene_painting_rotates_and_hua_ying_has_no_field_shadow() {
    use crate::openpal3::comdef::IScnSceneComponent;

    let assets = Rc::new(AssetManager::new(
        Rc::new(super::super::mechanism_tests::UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let root = assets.load_scn("q05", "n02");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    let painting = scene.get_root_object(5).unwrap();
    let placement = *painting.transform().borrow().matrix().floats();
    let local_pose = || {
        painting
            .children()
            .into_iter()
            .map(|child| *child.transform().borrow().matrix().floats())
            .collect::<Vec<_>>()
    };
    let duration = cvd_entity::animation_duration(&painting);
    assert!(duration > 0.);
    let start = local_pose();
    scene.update_mechanisms(duration);
    assert_eq!(local_pose(), start);
    scene.trigger_mechanism(5);
    scene.update_mechanisms(duration / 4.);
    assert_ne!(local_pose(), start);
    assert_eq!(*painting.transform().borrow().matrix().floats(), placement);
    let mut checkpoint = PersistentState::new(crate::GameType::PAL3.app_name().into());
    scene.snapshot_mechanisms(&mut checkpoint);
    let state = &checkpoint.mechanism_states("q05", "n02").unwrap()[&5];
    assert_eq!(state.animation_time, Some(duration / 2.));
    let halfway = local_pose();
    scene.trigger_mechanism(5);
    assert_eq!(local_pose(), halfway);
    scene.update_mechanisms(duration / 4.);
    let end = local_pose();
    assert_ne!(end, halfway);
    scene.trigger_mechanism(5);
    scene.update_mechanisms(duration / 4.);
    assert_eq!(local_pose(), end);
    scene.restore_mechanisms(&checkpoint);
    assert_eq!(local_pose(), halfway);

    scene.apply_hy_mode(2, true);
    for (id, expected) in [(0, true), (5, false)] {
        let role = scene.get_role_entity(id).unwrap();
        let shadow = role
            .children()
            .into_iter()
            .find(|child| child.name() == super::super::ROLE_SHADOW_ENTITY_NAME)
            .expect("shipped field shadow");
        assert_eq!(shadow.visible(), expected, "party slot {id}");
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH; CPU scene only"]
fn shipped_q01_scene_sword_shadow_follows_authored_work_mode() {
    use crate::openpal3::comdef::IScnSceneComponent;

    let assets = Rc::new(AssetManager::new(
        Rc::new(super::super::mechanism_tests::UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    let root = assets.load_scn("q01", "xa");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();

    // Both roles use model 110; only the fixed-height sword is shadowless.
    for (id, casts_shadow) in [(13, true), (14, false)] {
        let entity = scene.get_role_entity(id).unwrap();
        let controller = RoleController::get_role_controller(entity.clone()).unwrap();
        assert!(!entity.visible());
        controller.inner::<RoleController>().set_script_presence(1);
        assert!(entity.visible());
        assert_eq!(
            entity.children().iter().any(|child| child.name()
                == super::super::ROLE_SHADOW_ENTITY_NAME
                && child.visible()),
            casts_shadow,
            "scene role {id}"
        );
    }
}

#[test]
fn role_overlap_separates_same_layer_roles_without_reversing_them() {
    let a = Vec3::new(10., 0., 0.);
    let b = Vec3::new(0., 0., 0.);
    let target = role_overlap_target(a, b, 5., 5.).unwrap();
    assert!((target.x - 11.).abs() < 0.001);
    assert_eq!((target.y, target.z), (0., 0.));
    assert!(role_overlap_target(a, b, 4., 4.).is_none());
    assert!(role_overlap_target(a, a, 5., 5.).is_none());
}

#[test]
fn scripted_role_overlap_reenables_native_separation_in_both_titles() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (mut scene, actors) = fixture(game);
        scene.nav = Rc::new(player_navigation_fixture(
            (0., 0.),
            (0, 0, 4, 4),
            (8, 2, 8, 2),
            0.,
            0,
        ));
        scene.finish_script_initial_navigation();
        for (_, owner) in &actors {
            let role = owner.inner::<RoleController>();
            role.set_script_height_navigation(scene.nav.clone());
            role.set_native_presence(1);
            role.place_script_position(Vec3::new(60., 0., 60.)).unwrap();
        }
        let (first, owner) = &actors[0];
        let role = owner.inner::<RoleController>();
        first.set_name("ROLE_0");
        role.set_script_movement_source(0xff, 0);
        actors[1].1.inner::<RoleController>().walk();
        actors[2].1.inner::<RoleController>().set_native_presence(0);
        actors[1]
            .0
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(65., 1., 60.));
        let run_target = scene
            .player_movement_target(
                0,
                Vec3::new(40., 1., 60.),
                Vec3::new(1., 0., 0.),
                0.1,
                Some(200.),
                false,
                Some(role),
            )
            .unwrap();
        assert_eq!(run_target.x, 58.);
        role.place_script_position(run_target).unwrap();
        scene.on_updating(0.);
        assert!((first.transform().borrow().position().x - 38.6).abs() < 0.001);
        assert_eq!(actors[1].0.transform().borrow().position().x, 65.);
        first
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(60., 1., 60.));
        actors[1]
            .0
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(65., 1., 60.));
        role.set_script_overlap(1);
        scene.on_updating(0.);
        assert_eq!(first.transform().borrow().position().x, 60.);
        actors[1]
            .0
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(65., 1., 60.));
        role.set_script_overlap(0);
        let set_live_clearance = |clearance| {
            scene
                .script_mutable_navigation_mut()
                .unwrap()
                .sync_layer_clearances(0, &vec![clearance; 256]);
        };
        set_live_clearance(0);
        scene.on_updating(0.);
        assert_eq!(first.transform().borrow().position().x, 60.);
        set_live_clearance(2);
        scene.on_updating(0.);
        assert!(first.transform().borrow().position().x < 60.);
    }
}

#[test]
fn actor_overlap_waits_for_tracked_work_without_cancelling_paths() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (mut scene, actors) = fixture(game);
        scene.nav = Rc::new(player_navigation_fixture(
            (0., 0.),
            (0, 0, 4, 4),
            (8, 2, 8, 2),
            0.,
            0,
        ));
        scene.finish_script_initial_navigation();
        actors[2].1.inner::<RoleController>().set_native_presence(0);
        let first = actors[0].1.inner::<RoleController>();
        let second = actors[1].1.inner::<RoleController>();
        for party in [false, true] {
            actors[0]
                .0
                .set_name(if party { "ROLE_0" } else { "ROLE_7" });
            first.set_script_movement_source(if party { 0xff } else { 0 }, 0);
            for (role, x, target_x) in [(first, 60., 120.), (second, 65., 12.)] {
                role.set_native_presence(1);
                role.set_script_height_navigation(scene.nav.clone());
                let start = Vec3::new(x, 0., 60.);
                role.place_script_position(start).unwrap();
                let route =
                    super::super::ScriptRoute::new(&[start, Vec3::new(target_x, 0., 60.)]).unwrap();
                role.start_script_route(route, 60., 120.);
            }
            scene.set_role_overlap_waiting(true);
            scene.on_updating(0.);
            assert_eq!(first.physical_position().x, 60.);
            assert_eq!(second.physical_position().x, 65.);
            assert!(first.has_active_script_movement());
            assert!(second.has_active_script_movement());

            scene.set_role_overlap_waiting(false);
            scene.on_updating(0.);
            assert!((first.physical_position().x - 38.6).abs() < 0.001);
            assert_eq!(second.physical_position().x, 65.);
            assert!(first.has_active_script_movement());
            assert!(second.has_active_script_movement());
        }
    }
}

#[test]
fn actor_separation_visits_later_party_before_source_npcs() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (mut scene, actors) = fixture(game);
        scene.nav = Rc::new(player_navigation_fixture(
            (0., 0.),
            (0, 0, 4, 4),
            (8, 2, 8, 2),
            0.,
            0,
        ));
        scene.finish_script_initial_navigation();
        for (index, ((entity, owner), x)) in actors.iter().zip([60., 70., 40.]).enumerate() {
            let role = owner.inner::<RoleController>();
            role.set_native_presence(1);
            role.set_script_height_navigation(scene.nav.clone());
            role.place_script_position(Vec3::new(x, 0., 60.)).unwrap();
            if index < 2 {
                entity.set_name(&format!("ROLE_{index}"));
                role.set_script_movement_source(0xff, 0);
            }
        }
        scene.step_role_overlap();
        assert!((actors[0].1.inner::<RoleController>().physical_position().x - 66.4).abs() < 0.001);
    }
}

#[test]
fn actor_separation_uses_cached_source_attachments() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (mut scene, actors) = fixture(game);
        scene.nav = Rc::new(player_navigation_fixture(
            (0., 0.),
            (0, 0, 4, 4),
            (8, 2, 8, 2),
            0.,
            0,
        ));
        scene.finish_script_initial_navigation();
        scene.initialize_player_camera(Vec3::new(60., 0., 60.));
        {
            let mut camera = scene.scene.camera_mut();
            *camera = radiance::scene::Camera::new();
            camera.set_aspect(1.);
            camera.set_orthographic(48.);
            camera
                .transform_mut()
                .set_position(&Vec3::new(40., 0., 160.));
        }
        actors[2].1.inner::<RoleController>().set_native_presence(0);
        let first = actors[0].1.inner::<RoleController>();
        let second = actors[1].1.inner::<RoleController>();
        for role in [first, second] {
            role.set_native_presence(1);
            role.set_script_height_navigation(scene.nav.clone());
            role.active_animation()
                .inner::<AnimatedMeshComponent>()
                .set_model_bounds((Vec3::new(-1., 0., -1.), Vec3::new(1., 2., 1.)));
        }
        let place = |role: &RoleController, x| {
            role.place_script_position(Vec3::new(x, 0., 60.)).unwrap();
        };
        for party in [false, true] {
            if party {
                actors[0].0.set_name("ROLE_0");
                first.set_script_movement_source(0xff, 0);
            }
            place(first, 60.);
            place(second, 67.);
            scene.set_role_overlap_waiting(true);
            scene.on_updating(0.);
            assert!(!second.overlap_attached());
            scene.set_role_overlap_waiting(false);
            scene.on_updating(0.);
            assert_eq!(first.physical_position().x, 60.);

            place(second, 64.5);
            scene.on_updating(0.);
            assert_eq!(first.physical_position().x, 60.);
            assert!(second.overlap_attached());
            scene.on_updating(0.);
            assert!((first.physical_position().x - 38.1).abs() < 0.001);

            place(first, 60.);
            place(second, 67.);
            scene.set_role_overlap_waiting(true);
            scene.on_updating(0.);
            scene.set_role_overlap_waiting(false);
            second.play_script_action("attack", 0);
            assert!(second.overlap_attached());
            second.set_native_presence(0);
            scene.on_updating(0.);
            assert_eq!(first.physical_position().x, 60.);
            second.set_native_presence(1);
            scene.on_updating(0.);
            assert!((first.physical_position().x - 40.6).abs() < 0.001);
        }

        assert!(!second.overlap_attached());
        actors[1].0.set_name("ROLE_1");
        second.set_script_movement_source(0xff, 0);
        place(first, 60.);
        scene.on_updating(0.);
        assert!((first.physical_position().x - 40.6).abs() < 0.001);
    }
}

#[test]
fn actor_separation_applies_title_specific_type_two_pair_rules() {
    use crate::GameType::{PAL3, PAL3A};

    for (game, scene_type) in [(PAL3, 0), (PAL3, 2), (PAL3A, 0), (PAL3A, 2)] {
        let (mut scene, actors) = fixture(game);
        scene.scn_file.scene_type = scene_type;
        scene.nav = Rc::new(player_navigation_fixture(
            (0., 0.),
            (0, 0, 4, 4),
            (8, 2, 8, 2),
            0.,
            0,
        ));
        scene.finish_script_initial_navigation();
        actors[2].1.inner::<RoleController>().set_native_presence(0);
        let party_scan = (game, scene_type) != (PAL3, 2);
        for (kinds, pushed) in [
            ([0, 2], true),
            ([0xff, 0xff], party_scan),
            ([0xff, 0], party_scan),
            ([0xff, 2], scene_type == 0),
        ] {
            for (index, ((entity, owner), kind)) in actors.iter().zip(kinds).enumerate() {
                let controller = owner.inner::<RoleController>();
                entity.set_name(&format!("ROLE_{}", if kind == 0xff { index } else { 7 }));
                controller.set_script_movement_source(kind, 0);
                controller.set_native_presence(1);
                controller.set_script_height_navigation(scene.nav.clone());
                controller
                    .place_script_position(Vec3::new(60. + 5. * index as f32, 0., 60.))
                    .unwrap();
            }
            scene.step_role_overlap();
            let first = actors[0].1.inner::<RoleController>().physical_position();
            let expected = if pushed { 38.6 } else { 60. };
            assert!(
                (first.x - expected).abs() < 0.001,
                "{game:?} type {scene_type}, {kinds:?}"
            );
            assert_eq!(
                actors[1].1.inner::<RoleController>().physical_position().x,
                65.
            );
        }
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_type_two_dungeons_keep_monster_contact_without_a_party_push() {
    use crate::{GameType, openpal3::comdef::IScnSceneComponent};

    for (game, env, map, block) in [
        (GameType::PAL3, "PAL3_ASSET_PATH", "m01", "1"),
        (GameType::PAL3A, "PAL3A_ASSET_PATH", "m10", "2"),
    ] {
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(super::super::mechanism_tests::UnusedFactory),
            Rc::new(packfs::init_virtual_fs(std::env::var(env).unwrap(), None)),
            game,
        ));
        let root = assets.load_scn(map, block);
        root.load();
        let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
        let component = component.query_interface::<IScnSceneComponent>().unwrap();
        let scene = component.inner::<ScnScene>();
        assert_eq!(scene.scene_type(), 2);
        let (slot, monster) = scene
            .scn_file
            .roles
            .iter()
            .enumerate()
            .filter(|(_, role)| role.b1 == 2 && role.path_mode as u8 != 0 && role.dw74 != 0)
            .find_map(|(slot, _)| {
                let entity = scene.source_role_entities.borrow()[slot].clone()?;
                let owner = RoleController::get_role_controller(entity)?;
                let monster = owner.inner::<RoleController>();
                (monster.is_active() && monster.script_overlap().is_none_or(|value| value == 0))
                    .then_some((slot, owner))
            })
            .unwrap();
        for entity in scene.role_entities() {
            if let Some(owner) = RoleController::get_role_controller(entity) {
                owner.inner::<RoleController>().set_native_presence(0);
            }
        }
        let player_entity = scene.get_role_entity(0).unwrap();
        let player = RoleController::get_role_controller(player_entity.clone()).unwrap();
        let player = player.inner::<RoleController>();
        let monster = monster.inner::<RoleController>();
        let nav = scene.script_mutable_navigation().unwrap();
        let (width, height) = scene.nav.get_map_size(0);
        let (start, contact) = (0..height as i32)
            .flat_map(|z| (0..width as i32).map(move |x| (x, z)))
            .filter(|&(x, z)| {
                nav.cell(0, x, z).is_some_and(|point| point.walkable)
                    && scene
                        .nav
                        .script_path_cell(0, x, z, None)
                        .is_some_and(|point| point.walkable)
            })
            .find_map(|cell| {
                let start = scene.nav.role_grid_position(0, cell)?;
                let contact = Vec3::new(start.x + 5., start.y, start.z);
                let push = role_overlap_target(
                    start,
                    contact,
                    player.separation_radius(),
                    monster.separation_radius(),
                )?;
                let coord = scene.nav.role_cell(0, &push)?;
                nav.actor_path_cell(0, coord, player.separation_min_clearance(), start.y + 1.)
                    .is_some_and(|point| point.walkable)
                    .then_some((start, contact))
            })
            .expect("authored NAV must offer a contact with a walkable push destination");
        drop(nav);
        for (role, position) in [(player, start), (monster, contact)] {
            role.set_native_presence(1);
            role.set_nav_layer(0);
            role.place_script_position(position).unwrap();
        }
        let before = player.physical_position();
        scene.step_role_overlap();
        assert_eq!(player.physical_position().x, before.x);
        assert_eq!(player.physical_position().z, before.z);
        let trigger = scene
            .poll_world_encounter_with_blockers(&player_entity, 1, [0; 2])
            .expect("monster contact must still admit a battle");
        assert_eq!(trigger.source_ordinal, slot);
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_dungeons_retain_defeated_monster_presence_on_reentry() {
    use crate::{GameType, openpal3::comdef::IScnSceneComponent};

    for (game, env, map, block, next_map, next_block) in [
        (GameType::PAL3, "PAL3_ASSET_PATH", "m01", "1", "m01", "2"),
        (
            GameType::PAL3A,
            "PAL3A_ASSET_PATH",
            "m10",
            "2",
            "q08",
            "q08",
        ),
    ] {
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(super::super::mechanism_tests::UnusedFactory),
            Rc::new(packfs::init_virtual_fs(std::env::var(env).unwrap(), None)),
            game,
        ));
        let load = |map, block| {
            let root = assets.load_scn(map, block);
            root.load();
            let component = root
                .get_component(IScnSceneComponent::uuid())
                .unwrap()
                .query_interface::<IScnSceneComponent>()
                .unwrap();
            (root, component)
        };
        let (root, original) = load(map, block);
        let scene = original.inner::<ScnScene>();
        let mut monsters = scene
            .scn_file
            .roles
            .iter()
            .enumerate()
            .filter(|(_, authored)| authored.saves_monster_presence())
            .filter_map(|(slot, _)| {
                let entity = scene.source_role_entities.borrow()[slot].clone()?;
                let role = RoleController::get_role_controller(entity.clone())?;
                role.inner::<RoleController>()
                    .is_active()
                    .then_some((slot, entity, role))
            });
        let (slot, entity, role) = monsters
            .next()
            .expect("fixture needs a present monster with SCN +0x81 clear");
        let (control_slot, _, control) =
            monsters.next().expect("fixture needs an untouched monster");
        let control_presence = control.inner::<RoleController>().presence();
        let position = entity.transform().borrow().position();
        let moved = Vec3::add(&position, &Vec3::new(36., 0., -24.));
        entity.transform().borrow_mut().set_position(&moved);
        role.inner::<RoleController>().sync_external_position(moved);
        scene
            .capture_encounter_owner(slot)
            .unwrap()
            .finish(BattleReturn::ContinueStory {
                restore_input: true,
            });
        assert_eq!(role.inner::<RoleController>().presence(), 0);

        let mut state = PersistentState::new(game.app_name().into());
        state.set_scene_name(map.into(), block.into());
        scene.snapshot_mechanisms(&mut state);
        scene.snapshot_monster_presence(&mut state);
        root.unload();
        let (adjacent_root, adjacent) = load(next_map, next_block);
        let adjacent = adjacent.inner::<ScnScene>();
        for (from, target_map, target_block) in
            [(scene, next_map, next_block), (adjacent, map, block)]
        {
            let sce = assets.load_sce(from.name());
            let mut command = vec![63, 0, 0, 0];
            for name in [target_block, target_map] {
                command.extend_from_slice(&((name.len() + 1) as u16).to_le_bytes());
                command.extend_from_slice(name.as_bytes());
                command.push(0);
            }
            assert!(
                from.scn_file.nodes.iter().any(|node| {
                    sce.procs.get(&node.sce_proc_id).is_some_and(|proc| {
                        proc.inst
                            .windows(command.len())
                            .any(|bytes| bytes.eq_ignore_ascii_case(&command))
                    })
                }),
                "{game:?} {}/{} must have a direct exit to {target_map}/{target_block}",
                from.name(),
                from.sub_name()
            );
        }
        state.set_scene_name(next_map.into(), next_block.into());
        adjacent.snapshot_mechanisms(&mut state);
        adjacent.snapshot_monster_presence(&mut state);
        adjacent_root.unload();

        let (reentered_root, reentered) = load(map, block);
        let reentered = reentered.inner::<ScnScene>();
        reentered.restore_mechanisms(&state);
        reentered.restore_monster_presence(&state);
        let entity = reentered.source_role_entities.borrow()[slot]
            .clone()
            .unwrap();
        let role = RoleController::get_role_controller(entity.clone()).unwrap();
        assert_eq!(
            role.inner::<RoleController>().presence(),
            0,
            "{game:?} {map}/{block}"
        );
        assert!(!entity.visible());
        assert!(Vec3::sub(&entity.transform().borrow().position(), &position).norm2() < 0.0001);
        let control = reentered.source_role_entities.borrow()[control_slot]
            .clone()
            .unwrap();
        let control = RoleController::get_role_controller(control).unwrap();
        assert_eq!(
            control.inner::<RoleController>().presence(),
            control_presence
        );
        reentered_root.unload();
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH"]
fn shipped_pal3_fisherman_separation_uses_cached_radius_while_running() {
    use crate::{GameType, openpal3::comdef::IScnSceneComponent};

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(super::super::mechanism_tests::UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
        GameType::PAL3,
    ));
    let root = assets.load_scn("q01", "b");
    root.load();
    let component = root
        .get_component(IScnSceneComponent::uuid())
        .unwrap()
        .query_interface::<IScnSceneComponent>()
        .unwrap();
    let scene = component.inner::<ScnScene>();
    let player_entity = scene.get_role_entity(0).unwrap();
    let player = RoleController::get_role_controller(player_entity.clone()).unwrap();
    let player = player.inner::<RoleController>();
    let fisherman = scene.get_scene_npc(32).unwrap();
    for other in scene
        .role_entities()
        .into_iter()
        .filter_map(RoleController::get_role_controller)
    {
        other.inner::<RoleController>().set_native_presence(0);
    }
    let fisherman = RoleController::get_role_controller(fisherman).unwrap();
    let fisherman = fisherman.inner::<RoleController>();
    fisherman.set_native_presence(1);
    player.set_native_presence(1);
    player.run();
    let raised_contact = Vec3::new(-1157.0154, 26.99518, 2085.036);
    player_entity
        .transform()
        .borrow_mut()
        .set_position(&raised_contact);
    player.sync_external_position(raised_contact);
    scene.step_role_overlap();
    let pushed = player.physical_position();
    assert_eq!(pushed.y, 0.);
    assert_ne!(pushed.x, raised_contact.x);
    assert_eq!(scene.nav.role_cell(0, &pushed), Some((100, 363)));

    let start = Vec3::new(-1158.5525, 0., 2083.8145);
    player.place_script_position(start).unwrap();
    let old_target = role_overlap_target(
        start,
        fisherman.physical_position(),
        player.encounter_radius(),
        fisherman.encounter_radius(),
    )
    .unwrap();
    assert_eq!(scene.nav.role_cell(0, &old_target), Some((101, 362)));
    assert!(
        !scene
            .script_mutable_navigation()
            .unwrap()
            .cell(0, 101, 362)
            .unwrap()
            .walkable
    );
    scene.step_role_overlap();
    assert_eq!(
        scene.nav.role_cell(0, &player.physical_position()),
        Some((100, 363))
    );
    let mut clearance = scene.nav.script_clearances.borrow()[0].clone();
    clearance[363 * scene.nav.nav_file.maps[0].width as usize + 100] = 1;
    scene
        .script_mutable_navigation_mut()
        .unwrap()
        .sync_layer_clearances(0, &clearance);
    player.place_script_position(start).unwrap();
    scene.step_role_overlap();
    assert_eq!(Vec3::sub(&player.physical_position(), &start).norm2(), 0.);
}

#[test]
fn pal3a_actor_separation_checks_published_height_at_the_push_cell() {
    let (mut scene, actors) = fixture(crate::GameType::PAL3A);
    scene.nav = Rc::new(player_navigation_fixture(
        (0., 0.),
        (0, 0, 4, 4),
        (8, 2, 8, 2),
        0.,
        0,
    ));
    let mut blocker = super::super::mechanism_tests::node(0, 51, u16::MAX);
    blocker.position = Vec3::new(42., 100., 66.);
    scene.scn_file.nodes.push(blocker);
    scene
        .script_object_models
        .borrow_mut()
        .push(Some(ScriptLoadedModel {
            kind: 2,
            bounds: Some(ScriptPathBox {
                transform: radiance::math::Mat44::new_identity(),
                size: Vec3::new(12., 20., 12.),
            }),
        }));
    scene.finish_script_initial_navigation();
    assert_eq!(
        scene
            .script_mutable_navigation()
            .unwrap()
            .grid(0)
            .unwrap()
            .object_at((3, 5)),
        Some(0)
    );
    for (index, (_, owner)) in actors.iter().enumerate() {
        let role = owner.inner::<RoleController>();
        role.set_native_presence(u32::from(index < 2));
        role.set_script_height_navigation(scene.nav.clone());
    }
    actors[1]
        .1
        .inner::<RoleController>()
        .place_script_position(Vec3::new(65., 0., 60.))
        .unwrap();
    let displaced = actors[0].1.inner::<RoleController>();
    let physical = Vec3::new(60., 0., 60.);
    for (height, expected_x) in [(90., 60.), (89., 38.6)] {
        displaced.set_script_pose(super::super::ScriptMotionPose {
            physical,
            previous: physical,
            ground: physical,
            logical: Vec3::new(physical.x, height, physical.z),
        });
        scene.step_role_overlap();
        assert!((displaced.physical_position().x - expected_x).abs() < 0.001);
    }
}

#[test]
fn authored_patrol_crosses_blocked_nav_and_preserves_overshoot() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (mut scene, actors) = fixture(game);
        scene.nav = Rc::new(player_navigation_fixture(
            (0., 0.),
            (0, 0, 4, 4),
            (8, 2, 8, 2),
            0.,
            0,
        ));
        scene.finish_script_initial_navigation();
        scene
            .script_mutable_navigation_mut()
            .unwrap()
            .sync_layer_clearances(0, &vec![0; 256]);
        let (entity, owner) = &actors[0];
        let role = owner.inner::<RoleController>();
        role.set_native_presence(1);
        role.set_script_height_navigation(scene.nav.clone());
        let start = Vec3::new(30., 0., 30.);
        role.place_script_position(start).unwrap();
        role.set_patrol(vec![start, Vec3::new(55., 0., 30.)], 60.)
            .unwrap();

        scene.step_ambient_patrols(4.125);
        assert_eq!(entity.transform().borrow().position().x, 30.);
        scene.step_ambient_patrols(1.);
        assert_eq!(entity.transform().borrow().position().x, 48.);
        scene.scene.update(0.);
        assert_eq!(entity.world_transform().position().x, 48.);
        scene.step_ambient_patrols(1.);
        let position = entity.transform().borrow().position();
        assert_eq!([position.x, position.y, position.z], [66., 1., 30.]);
        scene.scene.update(0.);
        assert_eq!(entity.world_transform().position().x, 66.);
        scene.step_ambient_patrols(1.);
        assert_eq!(entity.transform().borrow().position().x, 66.);

        role.set_patrol(vec![start, Vec3::new(130., 75., 30.)], 60.)
            .unwrap();
        role.place_script_position(start).unwrap();
        role.set_script_height(12.);
        role.set_native_yaw(0.);
        scene.step_ambient_patrols(4.125);
        scene.step_ambient_patrols(0.);
        assert_eq!(role.physical_position().y, 12.);
        assert!(role.horizontal_facing().x > 0.999);
        scene.step_ambient_patrols(0.125);
        assert!((role.physical_position().y - 9.628292).abs() < 0.00001);
        assert_eq!(entity.transform().borrow().position().y, 1.);
    }
}

#[cfg(not(vita))]
mod emitter_tests {
    use super::*;
    pub(super) use crate::openpal3::comdef::IScnSceneComponent;
    use radiance::rendering::{ClipSpaceQuadDraw, ComponentFactory, RenderTarget, RenderingEngine};

    #[derive(Default)]
    pub(super) struct Sink(pub usize);

    impl RenderingEngine for Sink {
        fn submit_quads(
            &mut self,
            draws: Vec<ClipSpaceQuadDraw>,
        ) -> Result<(), Vec<ClipSpaceQuadDraw>> {
            self.0 += draws.len();
            Ok(())
        }
        fn begin_frame(&mut self) {}
        fn end_frame(&mut self) {}
        fn render(
            &mut self,
            _: Option<ComRc<IScene>>,
            _: radiance::scene::Viewport,
            _: radiance::imgui::ImguiFrame,
        ) {
        }
        fn render_scene_to_target(&mut self, _: ComRc<IScene>, _: &mut dyn RenderTarget) {}
        fn view_extent(&self) -> (u32, u32) {
            (800, 600)
        }
        fn component_factory(&self) -> Rc<dyn ComponentFactory> {
            crate::openpal3::scene::alpha_test_factory()
        }
    }
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires PAL3A_ASSET_PATH"]
fn pal3a_direct_scene_effect_starts_once_only_if_authored_active() {
    use emitter_tests::{IScnSceneComponent, Sink};

    let game = crate::GameType::PAL3A;
    let assets = Rc::new(AssetManager::new_for_game(
        super::super::alpha_test_factory(),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        game,
    ));
    let root = assets.load_scn("m06", "3");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    let scene = component.inner::<ScnScene>();
    let mut node = scene.scn_file.nodes[0].clone();
    node.name = "$one_shot".into();
    node.b[..4].copy_from_slice(&294i32.to_le_bytes());
    node.b49[..4].copy_from_slice(&161f32.to_le_bytes());
    assert_eq!(node.direct_scene_effect(game), Some(294));
    assert_eq!(node.scene_emitter_effect(game), None);
    assert_eq!(node.direct_scene_effect(crate::GameType::PAL3), None);

    node.active = 0;
    let (anchor, _) = scene.load_object_model(&node, &node.name, false);
    let anchor = anchor.unwrap();
    assert!(!anchor.visible());
    anchor.set_visible(true);
    for _ in 0..15 {
        scene.emitters.borrow_mut().update(&assets, &root, 1. / 60.);
    }
    let mut sink = Sink::default();
    assert_eq!(
        scene
            .emitters
            .borrow_mut()
            .submit(&root, &mut sink)
            .unwrap(),
        0
    );

    node.active = 1;
    let (anchor, _) = scene.load_object_model(&node, &node.name, true);
    let anchor = anchor.unwrap();
    assert!(anchor.visible());
    let mut emitters = scene.emitters.borrow_mut();
    for _ in 0..15 {
        emitters.update(&assets, &root, 1. / 60.);
    }
    assert_eq!(emitters.submit(&root, &mut sink).unwrap(), 2);

    // Nothing repeats after retirement, even if the script changes the object state.
    anchor.set_visible(false);
    emitters.update(&assets, &root, 0.01);
    assert_eq!(emitters.submit(&root, &mut sink).unwrap(), 2);
    emitters.update(&assets, &root, 110.);
    anchor.set_visible(true);
    for _ in 0..15 {
        emitters.update(&assets, &root, 1. / 60.);
    }
    assert_eq!(emitters.submit(&root, &mut sink).unwrap(), 0);
}

#[cfg(not(vita))]
#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_class_four_emitters_follow_title_specific_deactivation() {
    use emitter_tests::{IScnSceneComponent, Sink};

    for (game, env, map, block, id, effect) in [
        (crate::GameType::PAL3, "PAL3_ASSET_PATH", "m25", "1", 6, 275),
        (
            crate::GameType::PAL3A,
            "PAL3A_ASSET_PATH",
            "m06",
            "3",
            11,
            161,
        ),
    ] {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(std::env::var(env).unwrap(), None)),
            game,
        ));
        let root = assets.load_scn(map, block);
        root.load();
        let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
        let scene = component.inner::<ScnScene>();
        let node = scene
            .scn_file
            .nodes
            .iter()
            .find(|node| node.index == id)
            .unwrap();
        assert_eq!(node.scene_emitter_effect(game), Some(effect));
        assert_eq!(node.scene_fire_variant(game), None);
        let anchor = scene.get_root_object(i32::from(id)).unwrap();
        assert!(anchor.visible());
        assert!(anchor.children().is_empty());
        let mut sink = Sink::default();
        let mut emitters = scene.emitters.borrow_mut();
        for _ in 0..180 {
            emitters.update(&assets, &root, 1. / 60.);
            emitters.submit(&root, &mut sink).unwrap();
            if sink.0 > 0 {
                break;
            }
        }
        assert!(
            sink.0 > 0,
            "shipped effect {effect} never reached the renderer"
        );
        let name = anchor.name();
        let initial_group = emitters.group_for(&name).unwrap();
        anchor.set_visible(false);
        emitters.update(&assets, &root, 1. / 60.);
        let draws = emitters.submit(&root, &mut Sink::default()).unwrap();
        if game == crate::GameType::PAL3 {
            assert!(draws > 0, "PAL3 lets the in-flight effect drain");
            for _ in 0..(60 * 10) {
                emitters.update(&assets, &root, 1. / 60.);
            }
            assert_eq!(emitters.group_for(&name), None);
        } else {
            assert_eq!(draws, 0, "PAL3A stops the group's draws immediately");
        }
        anchor.set_visible(true);
        emitters.update(&assets, &root, 1. / 60.);
        let restarted = emitters.group_for(&name).unwrap();
        assert_ne!(initial_group, restarted);
        if effect == 275 {
            for _ in 0..(60 * 9) {
                emitters.update(&assets, &root, 1. / 60.);
            }
            assert_eq!(emitters.group_for(&name), Some(restarted));
            emitters.update(&assets, &root, 0.6);
            assert_ne!(emitters.group_for(&name).unwrap(), restarted);
        }
        drop(emitters);
        root.unload();
        assert_eq!(
            scene
                .emitters
                .borrow_mut()
                .submit(&root, &mut Sink::default())
                .unwrap(),
            0
        );
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_scene_fires_and_models_follow_authored_and_saved_visibility() {
    use crate::openpal3::comdef::IScnSceneComponent;
    use radiance::comdef::IFrameAnimationComponent;

    for (game, env, map, block, index, holder, anchor_y) in [
        (
            crate::GameType::PAL3,
            "PAL3_ASSET_PATH",
            "q09",
            "cn06a",
            7,
            true,
            30.,
        ),
        (
            crate::GameType::PAL3A,
            "PAL3A_ASSET_PATH",
            "q10",
            "n01y",
            2,
            true,
            30.,
        ),
        (
            crate::GameType::PAL3A,
            "PAL3A_ASSET_PATH",
            "m19",
            "2",
            34,
            false,
            1.,
        ),
        (
            crate::GameType::PAL3A,
            "PAL3A_ASSET_PATH",
            "m02",
            "1",
            46,
            false,
            0.,
        ),
    ] {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(std::env::var(env).unwrap(), None)),
            game,
        ));
        let root = assets.load_scn(map, block);
        let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
        component.on_loading();
        let scene = component.inner::<ScnScene>();
        let fire = scene.get_root_object(index).expect("shipped flame node");
        let flame = fire
            .children()
            .into_iter()
            .find(|child| child.name() == format!("EFFECT_FLAME_{index}"))
            .unwrap();
        assert!(
            flame
                .get_component(IFrameAnimationComponent::uuid())
                .is_some()
        );
        assert!(
            fire.children()
                .iter()
                .any(|child| child.name() == format!("EFFECT_GLOW_{index}"))
        );
        assert_eq!(
            fire.get_component(IStaticMeshComponent::uuid()).is_some(),
            holder
        );
        assert_eq!(flame.transform().borrow().position().y, anchor_y);
        assert!(
            root.visible_entities()
                .iter()
                .any(|entity| entity.name() == flame.name())
        );
        fire.set_visible(false);
        let mut state = PersistentState::new(game.app_name().into());
        scene.snapshot_mechanisms(&mut state);
        fire.set_visible(true);
        scene.restore_mechanisms(&state);
        assert!(
            !root
                .visible_entities()
                .iter()
                .any(|entity| entity.name() == flame.name())
        );
    }

    let game = crate::GameType::PAL3;
    let assets = Rc::new(AssetManager::new_for_game(
        super::super::alpha_test_factory(),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
        game,
    ));
    let root = assets.load_scn("q01", "ya");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let scene = component.inner::<ScnScene>();
    let hidden = scene
        .get_root_object(46)
        .expect("inactive local POL for type 17");
    assert!(!hidden.visible());
}

fn role(kind: u8) -> ScnRole {
    ScnRole {
        index: 7,
        b1: kind,
        name: "test".into(),
        w42: 0,
        facing: 0.,
        nav_layer: 0,
        position_x: 0.,
        position_z: 0.,
        flag_0x54: 1,
        dw58: 0,
        sce_proc_id: 0,
        dw60: 0,
        action_name: "attack".into(),
        dw74: 7301,
        dw78: 0,
        dw7c: 0,
        path_mode: 1,
        waypoint_count: 0,
        patrol_path: vec![],
        dw148: 0,
        dw14c: 0,
        move_speed: 0,
        dw154: vec![],
    }
}

pub(crate) fn fixture(
    game: crate::GameType,
) -> (ScnScene, Vec<(ComRc<IEntity>, ComRc<IRoleController>)>) {
    let root = CoreScene::create();
    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(super::super::mechanism_tests::UnusedFactory),
        Rc::new(mini_fs::MiniFs::new(true)),
        game,
    ));
    let scene = ScnScene::new(
        root.clone(),
        &assets,
        "fixture",
        "x",
        ScnFile {
            cpk_name: "fixture".into(),
            scn_name: "x".into(),
            scn_base_name: "x".into(),
            scene_type: 0,
            is_night: false,
            skybox_id: 0,
            roles: vec![role(2), role(2), role(2), role(1)],
            nodes: vec![],
        },
        NavFile {
            version: 1,
            maps: vec![],
            unknown2: vec![],
        },
    );
    let mut instances = vec![];
    // Slot0 represents a failed load; every authored ID deliberately collides.
    for ordinal in 1..4 {
        let entity = CoreEntity::create("ROLE_7".into(), true);
        let (controller, _) = super::super::role_action_fixture_for_game(entity.clone(), game);
        entity.add_component(
            IRoleController::uuid(),
            controller.query_interface::<IComponent>().unwrap(),
        );
        root.add_entity(entity.clone());
        if scene.nav.native {
            scene.source_role_entities.borrow_mut()[ordinal] = Some(entity.clone());
        }
        instances.push((entity, controller));
    }
    (scene, instances)
}

#[test]
fn scene_monster_records_exclude_flagged_roles_and_use_authored_ids() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (mut original, actors) = fixture(game);
        original.scn_file.roles[0].index = 39;
        original.scn_file.roles[1].index = 10;
        original.scn_file.roles[2].index = 20;
        original.scn_file.roles[2].path_mode = 0x101;
        original.scn_file.roles[3].index = 30;
        for ((_, role), raw_presence) in actors.iter().zip([0x102, 0, 0]) {
            role.inner::<RoleController>()
                .set_native_presence(raw_presence);
        }
        let mut state = PersistentState::new(game.app_name().into());
        original.snapshot_monster_presence(&mut state);
        let json = serde_json::to_string(&state).unwrap();
        let mut state: PersistentState = serde_json::from_str(&json).unwrap();

        let (mut loaded, actors) = fixture(game);
        loaded.scn_file.roles = original.scn_file.roles.clone();
        loaded.scn_file.roles.swap(1, 2);
        loaded.restore_monster_presence(&state);
        let presences = || {
            actors
                .iter()
                .map(|(_, role)| role.inner::<RoleController>().presence())
                .collect::<Vec<_>>()
        };
        assert_eq!(presences(), [1, 2, 1]);

        actors[1].1.inner::<RoleController>().set_native_presence(0);
        loaded.snapshot_monster_presence(&mut state);
        original.restore_monster_presence(&state);
        let original_entity = original.source_role_entities.borrow()[1].clone().unwrap();
        let role = RoleController::get_role_controller(original_entity).unwrap();
        assert_eq!(role.inner::<RoleController>().presence(), 0);
    }
}

#[test]
fn file_role_presence_uses_live_source_slots_and_rebinds_after_restore() {
    struct Checkpoint(std::path::PathBuf);
    impl Drop for Checkpoint {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_dir(self.0.parent().unwrap());
        }
    }
    let checkpoint = Checkpoint(
        std::env::temp_dir()
            .join(format!(
                "yaobow-role-presence-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
            ))
            .join("slot.json"),
    );
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (source, actors) = fixture(game);
        let mut state = PersistentState::new(game.app_name().into());
        state.set_scene_name("fixture".into(), "x".into());
        source.bind_role_presence(&mut state);
        actors[0]
            .1
            .inner::<RoleController>()
            .set_script_presence(256);
        actors[2]
            .1
            .inner::<RoleController>()
            .set_script_presence(-1);
        source
            .capture_encounter_owner(2)
            .unwrap()
            .finish(BattleReturn::ContinueStory {
                restore_input: true,
            });
        state.save_to_path(&checkpoint.0).unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&checkpoint.0).unwrap()).unwrap();
        assert_eq!(
            json["scene_role_presence"],
            serde_json::json!([null, 0, 0, 255])
        );
        let mut saved = PersistentState::load_from_path(game.app_name(), &checkpoint.0).unwrap();
        let (loaded, new_actors) = fixture(game);
        let paused = new_actors[0].1.inner::<RoleController>();
        paused.start_script_back_step(75.);
        let playback = paused.playback_id();
        loaded.restore_role_presence(&saved).unwrap();
        assert_eq!(paused.presence(), 0);
        assert!(!new_actors[0].0.visible());
        assert!(!paused.script_task_active());
        paused.set_native_presence(1);
        assert!(paused.script_task_active());
        assert_eq!(paused.playback_id(), playback);
        paused.set_native_presence(0);
        assert_eq!(new_actors[1].1.inner::<RoleController>().presence(), 0);
        assert_eq!(new_actors[2].1.inner::<RoleController>().presence(), 255);
        loaded.bind_role_presence(&mut saved);
        new_actors[1]
            .1
            .inner::<RoleController>()
            .set_script_presence(17);
        saved.save_to_path(&checkpoint.0).unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&checkpoint.0).unwrap()).unwrap();
        assert_eq!(
            json["scene_role_presence"],
            serde_json::json!([null, 0, 17, 255])
        );

        source.on_unloading();
        saved.set_scene_name("fixture".into(), "x".into());
        assert!(saved.scene_role_presence().is_none());
        let (fresh, fresh_actors) = fixture(game);
        fresh.bind_role_presence(&mut saved);
        assert!(
            fresh_actors
                .iter()
                .all(|(_, role)| role.inner::<RoleController>().presence() == 1)
        );
        let json = serde_json::to_value(&saved).unwrap();
        assert_eq!(
            json["scene_role_presence"],
            serde_json::json!([null, 1, 1, 1])
        );
    }
}

#[test]
fn file_role_presence_rejects_mismatched_counts_and_keeps_model_holes() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (source, actors) = fixture(game);
        let mut state = PersistentState::new(game.app_name().into());
        state.set_scene_name("fixture".into(), "x".into());
        source.bind_role_presence(&mut state);
        actors[0].1.inner::<RoleController>().set_script_presence(0);
        actors[1]
            .1
            .inner::<RoleController>()
            .set_script_presence(255);
        let json = serde_json::to_value(&state).unwrap();
        let saved = serde_json::from_value(json.clone()).unwrap();
        let (loaded, new_actors) = fixture(game);
        loaded.source_role_entities.borrow_mut()[1] = None;
        loaded.restore_role_presence(&saved).unwrap();
        assert_eq!(new_actors[0].1.inner::<RoleController>().presence(), 1);
        assert_eq!(new_actors[1].1.inner::<RoleController>().presence(), 255);

        let mut malformed = json.clone();
        malformed["scene_role_presence"]
            .as_array_mut()
            .unwrap()
            .pop();
        malformed["scene_role_presence"][2] = serde_json::json!(0);
        let malformed = serde_json::from_value(malformed).unwrap();
        assert!(loaded.restore_role_presence(&malformed).is_err());
        assert_eq!(new_actors[1].1.inner::<RoleController>().presence(), 255);
        let mut invalid_byte = json;
        invalid_byte["scene_role_presence"][1] = serde_json::json!(256);
        assert!(serde_json::from_value::<PersistentState>(invalid_byte).is_err());
    }
}

#[test]
#[ignore = "requires PAL3_ROLE_STATE_ORACLE; presence-only checkpoint projection"]
fn original_role_state_presence_replays_through_checkpoint_serialization() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_ROLE_STATE_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(native["cases"].as_array().unwrap().len(), 60);
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        for case in native["cases"].as_array().unwrap() {
            let (source, actors) = fixture(game);
            let mut state = PersistentState::new(game.app_name().into());
            state.set_scene_name("fixture".into(), "x".into());
            source.bind_role_presence(&mut state);
            actors[1]
                .1
                .inner::<RoleController>()
                .set_native_presence(case["source"]["presence"].as_i64().unwrap() as u32);
            let saved = serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
            let (loaded, new_actors) = fixture(game);
            loaded.restore_role_presence(&saved).unwrap();
            assert_eq!(
                new_actors[1].1.inner::<RoleController>().presence(),
                case["after"]["presence"].as_u64().unwrap() as u32,
                "{case}",
            );
            assert!(new_actors[0].1.inner::<RoleController>().is_active());
        }
    }
}

#[test]
fn encounter_owner_return_targets_source_slot_and_preserves_inactive_work() {
    let (scene, instances) = fixture(crate::GameType::PAL3);
    assert!(scene.load_role(0).is_none());
    assert!(scene.capture_encounter_owner(0).is_none());
    assert!(scene.capture_encounter_owner(3).is_none());
    assert!(scene.capture_encounter_owner(4).is_none());
    assert!(std::ptr::eq(
        &*scene.get_role_entity(7).unwrap(),
        &*instances[0].0
    ));
    let (entity, controller) = &instances[1];
    let role = controller.inner::<RoleController>();
    role.set_proc_id(321);
    role.set_nav_layer(1);
    role.set_patrol(vec![Vec3::new(0., 0., 0.), Vec3::new(0., 0., 60.)], 20.)
        .unwrap();
    role.walk();
    role.start_script_back_step(75.);
    let playback = role.playback_id();
    scene
        .capture_encounter_owner(2)
        .unwrap()
        .finish(BattleReturn::GameOver);
    assert!(role.is_active() && entity.visible());
    assert_eq!(role.playback_id(), playback);

    let owner = scene.capture_encounter_owner(2).unwrap();
    let mut lifecycle = StoryBattleLifecycle::default();
    let id = lifecycle.request([7301, 0, 0, 0, 0, 0], true).unwrap();
    lifecycle.begin(id).unwrap();
    lifecycle
        .finish_presentation(id, BattleOutcome::Victory)
        .unwrap();
    assert!(lifecycle.settle(id, || Err("failed commit")).is_err());
    assert!(role.is_active() && entity.visible());
    owner.finish(lifecycle.settle(id, || Ok::<_, ()>(())).unwrap());
    assert!(!role.is_active() && !entity.visible());
    assert!(instances[0].1.inner::<RoleController>().is_active());
    assert!(instances[0].0.visible());
    assert_eq!(role.proc_id(), 321);
    assert_eq!(role.nav_layer(), 1);
    assert_eq!(role.playback_id(), playback);
    scene.step_ambient_patrols(10.);
    role.on_updating(10.);
    assert_eq!(entity.transform().borrow().position().z, 0.);
    assert_eq!(
        role.patrol_phase(),
        super::super::role_controller::PatrolPhase::PauseAtStart
    );
    role.set_active(true);
    assert!(role.script_task_active());
    role.on_updating(0.125);
    assert_eq!(entity.transform().borrow().position().z, 8.75);
}

#[test]
fn captured_encounter_owner_cannot_retarget_a_reloaded_scene() {
    let (old, old_instances) = fixture(crate::GameType::PAL3);
    let captured = old.capture_encounter_owner(2).unwrap();
    old.on_unloading();
    assert!(old.capture_encounter_owner(2).is_none());
    let (new, new_instances) = fixture(crate::GameType::PAL3);
    captured.finish(BattleReturn::ContinueStory {
        restore_input: true,
    });
    assert!(!old_instances[1].1.inner::<RoleController>().is_active());
    assert!(new_instances[1].1.inner::<RoleController>().is_active());
    assert!(new.capture_encounter_owner(2).is_some());

    let (pal3a, instances) = fixture(crate::GameType::PAL3A);
    let owner = pal3a.capture_encounter_owner(2).unwrap();
    let role = instances[1].1.inner::<RoleController>();
    role.set_patrol(vec![Vec3::new(0., 0., 0.), Vec3::new(0., 0., 60.)], 20.)
        .unwrap();
    role.set_active(false);
    pal3a.step_ambient_patrols(0.);
    assert_eq!(
        role.patrol_phase(),
        super::super::role_controller::PatrolPhase::PauseAtStart
    );
    role.set_native_presence(256);
    owner.finish(BattleReturn::ContinueStory {
        restore_input: true,
    });
    assert_eq!(role.presence(), 0);
    assert!(instances[0].1.inner::<RoleController>().is_active());
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_ROLE_INITIALIZATION_ORACLE; CPU models only"]
fn original_role_presence_initialization_matches_loaded_role_variants() {
    use crate::openpal3::comdef::IScnSceneComponent;
    use crate::openpal3::loaders::nav_loader::NavMap;

    let vfs = Rc::new(packfs::init_virtual_fs(
        std::env::var("PAL3_ASSET_PATH").unwrap(),
        None,
    ));
    let assets = Rc::new(AssetManager::new(
        Rc::new(super::super::mechanism_tests::UnusedFactory),
        vfs.clone(),
    ));
    let root = assets.load_scn("m01", "1");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let loaded = component.inner::<ScnScene>();
    let ordinal = loaded
        .source_role_entities
        .borrow()
        .iter()
        .position(Option::is_some)
        .unwrap();
    let template = &loaded.scn_file.roles[ordinal];
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_ROLE_INITIALIZATION_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(native["cases"].as_array().unwrap().len(), 160);
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(super::super::mechanism_tests::UnusedFactory),
            vfs.clone(),
            game,
        ));
        for case in native["cases"].as_array().unwrap().iter().filter(|case| {
            case["model_present"] == true && matches!(case["movement"].as_u64().unwrap(), 0 | 2)
        }) {
            let mut source = template.clone();
            source.flag_0x54 = case["presence"].as_u64().unwrap() as u32;
            source.sce_proc_id = case["proc"].as_u64().unwrap() as u32;
            source.b1 = case["kind"].as_u64().unwrap() as u8;
            source.position_x = 0.;
            source.position_z = 0.;
            source.nav_layer = 0;
            source.patrol_path = if case["movement"] == 2 {
                vec![Vec3::new(0., 0., 0.), Vec3::new(10., 0., 0.)]
            } else {
                vec![]
            };
            let proc_id = source.sce_proc_id as i32;
            let expected = case["after"]["presence"].as_u64().unwrap() != 0;
            let mut file = loaded.scn_file.clone();
            file.roles = vec![source];
            file.nodes.clear();
            let scene = ScnScene::new(
                CoreScene::create(),
                &assets,
                "fixture",
                "x",
                file,
                NavFile {
                    version: 1,
                    maps: vec![NavMap {
                        layer_triggers: None,
                        max_coord: Vec3::new(20., 0., 20.),
                        min_coord: Vec3::new(0., 0., 0.),
                        width: 1,
                        height: 1,
                        map: vec![
                            vec![
                                NavMapPoint {
                                    height: 0.,
                                    distance_to_border: 0
                                };
                                2
                            ];
                            2
                        ],
                    }],
                    unknown2: vec![],
                },
            );
            let entity = scene
                .load_role(0)
                .expect("Verified original role model must load");
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            assert!(
                entity
                    .get_component(radiance::comdef::IAnimatedMeshComponent::uuid())
                    .is_some()
            );
            assert_eq!(
                role.presence(),
                case["after"]["presence"].as_u64().unwrap() as u32,
                "{case}"
            );
            assert_eq!(
                role.is_active(),
                expected,
                "{}, presence={}, proc={proc_id}, mode={}",
                game.config_key(),
                case["presence"],
                case["movement"]
            );
            assert_eq!(entity.visible(), expected);
            assert_eq!(role.proc_id(), proc_id);
            if expected && case["kind"] == 2 {
                scene
                    .capture_encounter_owner(0)
                    .unwrap()
                    .finish(BattleReturn::ContinueStory {
                        restore_input: true,
                    });
                assert!(!role.is_active());
                scene.on_unloading();
                let reloaded = scene.load_role(0).unwrap();
                let reloaded = RoleController::get_role_controller(reloaded).unwrap();
                assert!(reloaded.inner::<RoleController>().is_active());
                assert_eq!(
                    reloaded.inner::<RoleController>().presence(),
                    case["after"]["presence"].as_u64().unwrap() as u32
                );
                assert_eq!(reloaded.inner::<RoleController>().proc_id(), proc_id);
                assert!(!role.is_active());
            }
        }
    }
}

#[test]
#[ignore = "requires PAL3_ROLE_GROUND_ORACLE from local original NAV ground samples"]
fn role_ground_samples_match_original_navigation_and_indexed_floor_rules() {
    use crate::openpal3::loaders::nav_loader::NavMap;

    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_ROLE_GROUND_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    for case in native["cases"]
        .as_array()
        .unwrap()
        .iter()
        .chain(native["missing"].as_array().unwrap())
        .chain(native["edges"].as_array().unwrap())
    {
        let scalar = |value: &serde_json::Value| value.as_f64().unwrap() as f32;
        let layer = case["layer"].as_u64().unwrap() as usize;
        let origin = Vec3::new(scalar(&case["origin"][0]), 0., scalar(&case["origin"][2]));
        let block = scalar(&case["block"]);
        let nav = Nav::new(
            NavFile {
                version: 1,
                maps: (0..2)
                    .map(|_| NavMap {
                        layer_triggers: None,
                        min_coord: origin,
                        max_coord: Vec3::new(
                            scalar(&case["maximum"][0]),
                            0.,
                            scalar(&case["maximum"][2]),
                        ),
                        width: 3,
                        height: 2,
                        map: [[123.25, -5., 22.], [66., 88., 99.]]
                            .into_iter()
                            .map(|row| {
                                row.into_iter()
                                    .map(|height| NavMapPoint {
                                        height,
                                        distance_to_border: case["clearance"].as_u64().unwrap()
                                            as u32,
                                    })
                                    .collect()
                            })
                            .collect(),
                    })
                    .collect(),
                unknown2: vec![],
            },
            true,
        );
        let kind = case["kind"].as_u64().unwrap() as u16;
        if case["indexed"] == true {
            nav.floors.borrow_mut().insert(
                0,
                MechanismFloor {
                    kind,
                    layer,
                    position: Vec3::new(0., scalar(&case["floor_y"]), 0.),
                    rotation: 0.,
                    min: origin,
                    max: Vec3::new(origin.x + block * 3., 0., origin.z + block * 2.),
                    enabled: case["active"] == true && !matches!(kind, 11 | 44),
                },
            );
        }
        let point = Vec3::new(
            scalar(&case["point"][0]),
            scalar(&case["point"][1]),
            scalar(&case["point"][2]),
        );
        assert_eq!(
            nav.role_ground_height(layer, &point),
            scalar(&case["height"]),
            "{case}",
        );
    }
}

fn player_navigation_fixture(
    origin: (f32, f32),
    source: (i32, i32, i32, i32),
    destination: (i32, i32, i32, i32),
    destination_height: f32,
    source_layer: usize,
) -> Nav {
    use crate::openpal3::loaders::nav_loader::{NavLayerTrigger, NavMap};
    Nav::new(
        NavFile {
            version: 2,
            maps: (0..2)
                .map(|layer| {
                    let rect = if layer == source_layer {
                        source
                    } else {
                        destination
                    };
                    NavMap {
                        layer_triggers: Some(
                            std::iter::once(NavLayerTrigger {
                                nav_coord_min: (rect.0, rect.1),
                                nav_coord_max: (rect.2, rect.3),
                            })
                            .chain((1..8).map(|_| NavLayerTrigger {
                                nav_coord_min: (0, 0),
                                nav_coord_max: (0, 0),
                            }))
                            .collect(),
                        ),
                        min_coord: Vec3::new(origin.0, 0., origin.1),
                        max_coord: Vec3::new(origin.0 + 203., 0., origin.1 + 197.),
                        width: 16,
                        height: 16,
                        map: vec![
                            vec![
                                NavMapPoint {
                                    height: if layer == source_layer {
                                        0.
                                    } else {
                                        destination_height
                                    },
                                    distance_to_border: 3,
                                };
                                16
                            ];
                            16
                        ],
                    }
                })
                .collect(),
            unknown2: vec![],
        },
        true,
    )
}

#[test]
fn player_layer_transition_uses_paired_cells_facing_and_strict_distance() {
    let position = Vec3::new(30., 1., 30.);
    for layer in 0..2 {
        let nav = player_navigation_fixture((0., 0.), (0, 0, 4, 4), (3, 2, 4, 3), 0., layer);
        let (next_layer, target) = nav
            .player_layer_transition(layer, position, Vec3::new(1., 0., 0.))
            .unwrap();
        assert_eq!(next_layer, 1 - layer);
        assert_eq!((target.x, target.y, target.z), (42., 0., 30.));
        assert!(
            nav.player_layer_transition(layer, position, Vec3::new(-1., 0., 0.))
                .is_none()
        );
        assert!(
            nav.player_layer_transition(layer, position, Vec3::new(0.3, 0., 0.))
                .is_none()
        );
        let nav = player_navigation_fixture((0., 0.), (0, 0, 4, 4), (8, 2, 8, 2), 1., layer);
        assert!(
            nav.player_layer_transition(layer, position, Vec3::new(1., 0., 0.))
                .is_none(),
            "exactly 72 world units must not switch"
        );
    }
}

#[test]
fn player_layer_handoff_survives_arrow_release_but_not_loss_of_control() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (mut scene, actors) = fixture(game);
        scene.nav = Rc::new(player_navigation_fixture(
            (0., 0.),
            (2, 2, 2, 2),
            (3, 2, 3, 2),
            10.,
            0,
        ));
        let (player, controller) = &actors[0];
        let controller = controller.inner::<RoleController>();
        let (other, other_controller) = &actors[1];
        let other_controller = other_controller.inner::<RoleController>();
        let update = |has_input| scene.update_player_layer(player, controller, has_input);
        let stage = |entity: &ComRc<IEntity>, x: f32| {
            entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(x, 1., 30.))
                .look_at(&Vec3::new(x + 1., 1., 30.));
        };

        stage(player, 30.);
        assert!(update(false).is_none());
        stage(player, 18.);
        assert!(update(true).is_none());
        stage(other, 30.);
        assert!(
            scene
                .update_player_layer(other, other_controller, false)
                .is_none()
        );

        assert!(update(true).is_none());
        stage(player, 30.);
        scene.clear_ground_control();
        assert!(update(false).is_none());

        stage(player, 18.);
        assert!(update(true).is_none());
        stage(player, 30.);
        let (layer, position) = update(false).unwrap();
        assert_eq!(
            (layer, position.x, position.y, position.z),
            (1, 42., 11., 30.)
        );
        assert_eq!(controller.nav_layer(), 1);
        assert!(update(false).is_none());
    }
}

#[test]
fn player_movement_uses_live_occupancy_native_cells_step_cap_and_height_guard() {
    let (mut scene, _) = fixture(crate::GameType::PAL3);
    scene.nav = Rc::new(player_navigation_fixture(
        (0., 0.),
        (0, 0, 4, 4),
        (3, 2, 4, 3),
        0.,
        0,
    ));
    scene.finish_script_initial_navigation();
    let position = Vec3::new(30., 1., 30.);
    let direction = Vec3::new(1., 0., 0.);
    let step =
        |delta, pass| scene.player_movement_target(0, position, direction, delta, None, pass, None);
    let target = step(1., false).unwrap();
    assert_eq!((target.x, target.y, target.z), (48., 1., 30.));
    assert_eq!(step(0.01, false).unwrap().x, 32.);
    let target_at_speed = |speed| {
        scene
            .player_movement_target(0, position, direction, 1. / 60., Some(speed), false, None)
            .unwrap()
    };
    assert!((target_at_speed(100.).x - position.x - 100. / 60.).abs() < 1e-5);
    assert!((target_at_speed(200.).x - position.x - 200. / 60.).abs() < 1e-5);
    assert!(step(f32::NAN, false).is_none());
    scene
        .script_mutable_navigation
        .borrow_mut()
        .as_mut()
        .unwrap()
        .sync_layer_clearances(0, &vec![0; 256]);
    assert!(step(0.01, false).is_none());
    assert_eq!(step(0.01, true).unwrap().x, 32.);
    assert!(
        scene
            .player_movement_target(
                0,
                Vec3::new(30., -44., 30.),
                direction,
                0.01,
                None,
                true,
                None
            )
            .is_some(),
        "exactly 45 height units are accepted"
    );
    assert!(
        scene
            .player_movement_target(
                0,
                Vec3::new(30., -44.01, 30.),
                direction,
                0.01,
                None,
                true,
                None
            )
            .is_none()
    );
}

#[test]
fn pal3a_player_movement_uses_kind51_height_band() {
    let game = crate::GameType::PAL3A;
    let (mut scene, _) = fixture(game);
    scene.nav = Rc::new(player_navigation_fixture(
        (0., 0.),
        (0, 0, 4, 4),
        (3, 2, 4, 3),
        0.,
        0,
    ));
    scene.finish_script_initial_navigation();
    let mut blocker = super::super::mechanism_tests::node(0, 51, u16::MAX);
    blocker.position = Vec3::new(42., 1., 30.);
    let model = ScriptLoadedModel {
        kind: 2,
        bounds: Some(ScriptPathBox {
            transform: radiance::math::Mat44::new_identity(),
            size: Vec3::new(12., 10., 12.),
        }),
    };
    let mut clearances = vec![3; 256];
    clearances[2 * 16 + 3] = 0;
    *scene.script_mutable_navigation_mut().unwrap() =
        ScriptInitialNavigation::new_with_global_switch(
            &[blocker],
            &[Some(model)],
            vec![ScriptInitialLayer {
                width: 16,
                height: 16,
                origin: (0., 0.),
                clearances,
            }],
            ("m10", "2"),
            game,
            None,
        )
        .unwrap()
        .to_mutable();
    for (height, expected) in [(-5., true), (-4., false), (6., false), (7., true)] {
        let target = scene.player_movement_target(
            0,
            Vec3::new(35., height, 30.),
            Vec3::new(1., 0., 0.),
            0.06,
            Some(100.),
            false,
            None,
        );
        assert_eq!(
            target.map(|p| p.x),
            expected.then_some(41.),
            "height {height}"
        );
    }
}

#[test]
fn player_movement_respects_pal3a_steep_step_guard_in_a_narrow_ramp() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (mut scene, actors) = fixture(game);
        let mut nav = player_navigation_fixture((0., 0.), (0, 0, 4, 4), (3, 2, 4, 3), 0., 0);
        let map = &mut nav.nav_file.maps[0].map;
        map[2][3].height = 25.;
        map[2][4].height = 54.;
        map[2][5].height = 84.;
        scene.nav = Rc::new(nav);
        scene.finish_script_initial_navigation();
        let mut clearances = vec![0; 256];
        clearances[2 * 16 + 2..2 * 16 + 6].fill(2);
        for row in clearances.chunks_exact_mut(16) {
            row[15] = 2;
        }
        scene
            .script_mutable_navigation_mut()
            .unwrap()
            .sync_layer_clearances(0, &clearances);
        let (entity, role) = &actors[0];
        let controller = role.inner::<RoleController>();
        let mut position = Vec3::new(30., 1., 30.);
        let advance = |position: Vec3, direction: Vec3, delta, pass| {
            entity
                .transform()
                .borrow_mut()
                .set_position(&position)
                .look_at(&Vec3::add(&position, &direction));
            scene.player_movement_target(
                0,
                position,
                direction,
                delta,
                Some(200.),
                pass,
                Some(controller),
            )
        };

        let direction = Vec3::new(1., 0., 0.);
        for (delta, x, y) in [(0.02, 34., 1.), (0.04, 42., 26.), (0.04, 50., 55.)] {
            position = advance(position, direction, delta, false).unwrap();
            assert_eq!((position.x, position.y, position.z), (x, y, 30.));
        }

        // A long frame still only attempts 18 units. Both ordinary height
        // guards would accept the result, but PAL3A rejects before wall probes.
        let xyz = |point: Vec3| (point.x, point.y, point.z);
        let expected = (game == crate::GameType::PAL3).then_some((68., 85., 30.));
        assert_eq!(advance(position, direction, 0.15, false).map(xyz), expected);
        assert_eq!(
            advance(position, direction, 0.15, true).map(xyz),
            Some((68., 85., 30.))
        );

        let edge = Vec3::new(186., 1., 30.);
        let expected = (game == crate::GameType::PAL3).then_some((186., 1., 48.));
        assert_eq!(advance(edge, direction, 0.15, false).map(xyz), expected);
    }
}

#[test]
fn field_mouse_route_uses_live_grid_to_go_around_a_wall() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (mut scene, actors) = fixture(game);
        scene.nav = Rc::new(player_navigation_fixture(
            (0., 0.),
            (0, 0, 4, 4),
            (3, 2, 4, 3),
            0.,
            0,
        ));
        scene.finish_script_initial_navigation();
        let mut clearance = vec![3; 256];
        for z in 0..=4 {
            clearance[z * 16 + 3] = 0;
        }
        scene
            .script_mutable_navigation_mut()
            .unwrap()
            .sync_layer_clearances(0, &clearance);
        let controller = actors[0].1.inner::<RoleController>();
        controller.sync_external_position(Vec3::new(30., 1., 30.));
        let target = Vec3::new(66., 1., 30.);
        let route = scene.field_mouse_route(controller, target).unwrap();
        assert!(
            route.iter().any(|point| point.z >= 66.),
            "{game:?}: must go around the wall"
        );
        let end = route.first().unwrap();
        assert_eq!([end.x, end.z], [target.x, target.z]);

        let mut position = controller.physical_position();
        for waypoint in route.into_iter().rev() {
            let mut reached = false;
            for _ in 0..120 {
                let offset = Vec3::new(waypoint.x - position.x, 0., waypoint.z - position.z);
                let distance = offset.norm();
                if distance <= 0.5 {
                    reached = true;
                    break;
                }
                position = scene
                    .player_movement_target(
                        0,
                        position,
                        Vec3::scalar_mul(distance.recip(), &offset),
                        0.02,
                        Some((distance / 0.02).min(200.)),
                        false,
                        Some(controller),
                    )
                    .unwrap_or_else(|| {
                        panic!("{game:?}: blocked moving from {position:?} to {waypoint:?}")
                    });
                controller.sync_external_position(position);
            }
            assert!(reached, "{game:?}: did not reach {waypoint:?}");
        }
    }
}

#[test]
fn player_movement_slides_at_live_nav_walls_in_both_titles() {
    let clearances: Vec<_> = (0..256)
        .map(|index| if index % 16 <= 2 { 3 } else { 0 })
        .collect();
    let position = Vec3::new(30., 1., 30.);
    let direction = Vec3::new(1., 0., 0.);
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (mut scene, actors) = fixture(game);
        scene.nav = Rc::new(player_navigation_fixture(
            (0., 0.),
            (0, 0, 4, 4),
            (3, 2, 4, 3),
            0.,
            0,
        ));
        scene.finish_script_initial_navigation();
        scene
            .script_mutable_navigation_mut()
            .unwrap()
            .sync_layer_clearances(0, &clearances);
        let (entity, role) = &actors[0];
        entity
            .transform()
            .borrow_mut()
            .set_position(&position)
            .look_at(&Vec3::new(31., 1., 30.));
        let slide = scene
            .player_movement_target(
                0,
                position,
                direction,
                0.04,
                None,
                false,
                Some(role.inner::<RoleController>()),
            )
            .unwrap();
        assert_eq!(
            (slide.x, slide.y, slide.z),
            (30., 1., 38.),
            "{}",
            game.app_name()
        );
    }
}

#[test]
#[ignore = "requires PAL3_PLAYER_LAYER_ORACLE from the original 41b6c0 routine"]
fn player_layer_transitions_match_original_paired_rectangle_routine() {
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_PLAYER_LAYER_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    for case in native.as_array().unwrap() {
        let scalar = |v: &serde_json::Value| v.as_f64().unwrap() as f32;
        let vector = |v: &serde_json::Value| Vec3::new(scalar(&v[0]), scalar(&v[1]), scalar(&v[2]));
        let layer = case["layer"].as_u64().unwrap() as usize;
        let rect: Vec<_> = case["destination"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_i64().unwrap() as i32)
            .collect();
        let nav = player_navigation_fixture(
            (scalar(&case["origin"][0]), scalar(&case["origin"][1])),
            (0, 0, 4, 4),
            (rect[0], rect[1], rect[2], rect[3]),
            scalar(&case["height"]),
            layer,
        );
        let actual =
            nav.player_layer_transition(layer, vector(&case["position"]), vector(&case["facing"]));
        assert_eq!(actual.is_some(), !case["result"].is_null(), "{case}");
        if let Some((next_layer, target)) = actual {
            assert_eq!(next_layer, 1 - layer);
            assert!(
                Vec3::sub(&target, &vector(&case["result"])).norm() < 0.0001,
                "{case}"
            );
        }
    }
}
#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_ROLE_FIXED_HEIGHT_ORACLE; CPU models only"]
fn original_role_fixed_height_matches_loaded_npc_presentation() {
    use crate::openpal3::comdef::IScnSceneComponent;
    use crate::openpal3::loaders::nav_loader::NavMap;

    let vfs = Rc::new(packfs::init_virtual_fs(
        std::env::var("PAL3_ASSET_PATH").unwrap(),
        None,
    ));
    let assets = Rc::new(AssetManager::new(
        Rc::new(super::super::mechanism_tests::UnusedFactory),
        vfs.clone(),
    ));
    let root = assets.load_scn("m01", "1");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let loaded = component.inner::<ScnScene>();
    let ordinal = loaded
        .source_role_entities
        .borrow()
        .iter()
        .position(Option::is_some)
        .unwrap();
    let template = &loaded.scn_file.roles[ordinal];
    let native: serde_json::Value = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_ROLE_FIXED_HEIGHT_ORACLE").unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(native["cases"].as_array().unwrap().len(), 216);
    let logical_ground = native["cases"][0]["initialized"]["logical"][1]
        .as_f64()
        .unwrap() as f32;
    let ground = logical_ground - 1.;
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(super::super::mechanism_tests::UnusedFactory),
            vfs.clone(),
            game,
        ));
        for case in native["cases"].as_array().unwrap() {
            let mut source = template.clone();
            source.b1 = case["kind"].as_u64().unwrap() as u8;
            source.flag_0x54 = case["presence"].as_u64().unwrap() as u32;
            source.sce_proc_id = case["proc"].as_u64().unwrap() as u32;
            source.dw58 = case["movement"].as_u64().unwrap() as u32;
            source.dw60 = (case["height"].as_f64().unwrap() as f32).to_bits();
            source.dw14c = u32::from(case["playing"].as_bool().unwrap());
            source.position_x = 10.;
            source.position_z = 30.;
            source.nav_layer = 0;
            source.patrol_path = vec![Vec3::new(10., 0., 30.), Vec3::new(40., 0., 60.)];
            source.move_speed = 20;
            let mut file = loaded.scn_file.clone();
            file.roles = vec![source];
            file.nodes.clear();
            let scene = ScnScene::new(
                CoreScene::create(),
                &assets,
                "fixture",
                "x",
                file,
                NavFile {
                    version: 1,
                    maps: vec![NavMap {
                        layer_triggers: None,
                        max_coord: Vec3::new(48., 0., 48.),
                        min_coord: Vec3::new(0., 0., 0.),
                        width: 3,
                        height: 3,
                        map: vec![
                            vec![
                                NavMapPoint {
                                    height: ground,
                                    distance_to_border: 0,
                                };
                                3
                            ];
                            3
                        ],
                    }],
                    unknown2: vec![],
                },
            );
            let entity = scene.load_role(0).unwrap();
            let controller = RoleController::get_role_controller(entity.clone()).unwrap();
            let role = controller.inner::<RoleController>();
            assert_eq!(
                role.script_movement_source(),
                (case["kind"].as_u64().unwrap() as u8, 20)
            );
            let expected_y = case["initialized"]["logical"][1].as_f64().unwrap() as f32;
            let position = entity.transform().borrow().position();
            assert_eq!(
                [position.x, position.y, position.z],
                [10., expected_y, 30.],
                "{}: {case}",
                game.config_key(),
            );
            if case["movement"] == 3 {
                assert!(!role.has_patrol());
                scene.scene.add_entity(entity.clone());
                scene.step_ambient_patrols(10.);
                let position = entity.transform().borrow().position();
                assert_eq!([position.x, position.y, position.z], [10., expected_y, 30.]);
            } else if role.has_patrol() {
                scene.scene.add_entity(entity.clone());
                scene.step_ambient_patrols(0.125);
                assert_eq!(entity.transform().borrow().position().y, logical_ground);
                role.place_script_position(Vec3::new(10., 0., 30.)).unwrap();
            }
            role.start_script_back_step(75.);
            controller.on_updating(0.);
            let accepted = case["presence"] != 0
                && (f64::from(logical_ground) - f64::from(expected_y)).abs() <= 45.;
            assert_eq!(
                entity.transform().borrow().position().y,
                if accepted { logical_ground } else { expected_y },
                "{}: {case}",
                game.config_key(),
            );
            if case["presence"] != 0 {
                assert_eq!(role.script_task_active(), accepted, "{case}");
            }
            if accepted {
                scene.nav.floors.borrow_mut().insert(
                    1,
                    MechanismFloor {
                        kind: 22,
                        layer: 0,
                        position: Vec3::new(0., ground + 10., 0.),
                        rotation: 0.,
                        min: Vec3::new(0., 0., 0.),
                        max: Vec3::new(100., 0., 100.),
                        enabled: true,
                    },
                );
                controller.on_updating(0.);
                assert_eq!(
                    entity.transform().borrow().position().y,
                    logical_ground + 10.
                );
                assert!(role.script_task_active());
            }
            let busy = role.script_task_active();
            let presence = role.presence();
            let placement = role.place_script_grid((0, 2)).unwrap();
            assert_eq!(
                [placement.x, placement.y, placement.z],
                [6., logical_ground + if accepted { 10. } else { 0. }, 30.],
                "{case}",
            );
            assert_eq!(role.script_task_active(), busy, "{case}");
            assert_eq!(role.presence(), presence, "{case}");
        }
    }
}

#[test]
#[ignore = "requires original assets via PAL3_ASSET_PATH; CPU scenes only"]
fn shipped_encounter_owner_slots_survive_synchronous_and_deferred_loading() {
    use crate::openpal3::comdef::IScnSceneComponent;

    let assets = Rc::new(AssetManager::new(
        Rc::new(super::super::mechanism_tests::UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
    ));
    for (map, block) in [("m01", "1"), ("m24", "3")] {
        let mut checkpoint = None;
        for deferred in [false, true] {
            let root = if deferred {
                assets.load_scn_deferred(map, block)
            } else {
                assets.load_scn(map, block)
            };
            let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
            component.on_loading();
            let component = component.query_interface::<IScnSceneComponent>().unwrap();
            let scene = component.inner::<ScnScene>();
            if deferred {
                assert!(
                    scene
                        .source_role_entities
                        .borrow()
                        .iter()
                        .all(Option::is_none)
                );
                let mut finished = false;
                for _ in 0..1000 {
                    if scene.advance_loading() == 1. {
                        finished = true;
                        break;
                    }
                }
                assert!(finished, "{map}/{block} must finish loading");
            }
            let sources = scene.source_role_entities.borrow();
            assert_eq!(sources.len(), scene.scn_file.roles.len());
            let loaded: Vec<_> = sources.iter().filter_map(Clone::clone).collect();
            let published: Vec<_> = root
                .root_entities()
                .into_iter()
                .filter(|entity| entity.name().starts_with("ROLE_"))
                .skip(6)
                .collect();
            assert_eq!(loaded.len(), published.len());
            for (ordinal, (source, entity)) in
                scene.scn_file.roles.iter().zip(sources.iter()).enumerate()
            {
                assert_eq!(
                    scene.capture_encounter_owner(ordinal).is_some(),
                    source.b1 == 2 && entity.is_some(),
                    "{map}/{block}, deferred={deferred}, source{ordinal}"
                );
                if let Some(entity) = entity {
                    let controller = RoleController::get_role_controller(entity.clone()).unwrap();
                    assert_eq!(
                        controller.inner::<RoleController>().is_active(),
                        source.flag_0x54 as u8 != 0,
                        "{map}/{block}, deferred={deferred}, source{ordinal} presence"
                    );
                    if source.b1 != 2 && source.dw58 == 3 {
                        assert_eq!(
                            entity.transform().borrow().position().y,
                            f32::from_bits(source.dw60),
                            "{map}/{block}, deferred={deferred}, source{ordinal} fixed height",
                        );
                    }
                }
            }
            for (source, published) in loaded.iter().zip(&published) {
                assert!(std::ptr::eq(&**source, &**published));
            }
            assert!(
                scene.scn_file.roles.iter().any(|source| source.b1 == 2),
                "{map}/{block} must exercise actual encounter sources"
            );
            if let Some(saved) = &checkpoint {
                scene.restore_role_presence(saved).unwrap();
                for (ordinal, entity) in sources.iter().enumerate() {
                    if let Some(entity) = entity {
                        let controller =
                            RoleController::get_role_controller(entity.clone()).unwrap();
                        assert_eq!(
                            controller.inner::<RoleController>().presence(),
                            u32::from(ordinal as u8),
                            "{map}/{block}, restored source{ordinal}",
                        );
                    }
                }
            } else {
                let mut state = PersistentState::new(crate::GameType::PAL3.app_name().into());
                state.set_scene_name(map.into(), block.into());
                scene.bind_role_presence(&mut state);
                for (ordinal, entity) in sources.iter().enumerate() {
                    if let Some(entity) = entity {
                        let controller =
                            RoleController::get_role_controller(entity.clone()).unwrap();
                        controller
                            .inner::<RoleController>()
                            .set_native_presence(0x100 + ordinal as u32);
                    }
                }
                checkpoint =
                    Some(serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap());
            }
        }
    }
}

#[test]
fn parse_monster_scene_config_reads_native_keys() {
    let sample = "\
BEGIN, role
WalkSpeed $100&
WalkForce $700&
PWalkSpeed $90&
END
BEGIN, monster
FreeRangeS $40&
FreeRangeM $60&
FreeRangeL $100&
FreeSpeedS $30&
FreeSpeedM $50&
FreeSpeedL $100&
FindRadiusL $260&
AttackSpeedS $95&
AttackSpeedM $125&
AttackSpeedL $155&
AttackRange $1.75&
END
";
    let cfg = parse_monster_scene_config(sample);
    assert_eq!(cfg.npc_walk_speed, 100.);
    assert_eq!(cfg.walk_force, 700.);
    assert_eq!(cfg.walk_speed(0), 90.);
    assert_eq!(cfg.walk_range, [40., 60., 100.]);
    assert_eq!(cfg.walk_speed, [30., 50., 100.]);
    assert_eq!(cfg.find_radius_l, 260.);
    assert_eq!(cfg.attack_speed, [95., 125., 155.]);
    assert_eq!(cfg.attack_range, 1.75);
    assert_eq!(cfg.walk_range(0), 0.);
    assert_eq!(cfg.walk_range(2), 60.);
}

#[test]
fn monster_free_roam_starts_before_acquisition_and_preserves_stationary_roles() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (mut scene, instances) = fixture(game);
        scene.nav = Rc::new(player_navigation_fixture(
            (-100., -100.),
            (0, 0, 0, 0),
            (0, 0, 0, 0),
            0.,
            0,
        ));
        let home = Vec3::new(0., 1., 0.);
        let config = MonsterAiConfig {
            home: [home.x, home.z],
            return_radius: 400.,
            sight_radius: 400.,
            walk_speed: 50.,
            chase_speed: 160.,
        };
        let (roaming, roaming_rc) = &instances[0];
        let (stationary, stationary_rc) = &instances[1];
        let roam = roaming_rc.inner::<RoleController>();
        let still = stationary_rc.inner::<RoleController>();
        for (entity, role, range) in [(roaming, roam, 40.), (stationary, still, 0.)] {
            entity.transform().borrow_mut().set_position(&home);
            role.set_native_yaw(90.);
            role.set_monster_ai(config);
            role.set_monster_roam(range, 800., 37);
        }
        // Even authored NPC walk data cannot make a class-zero monster roam.
        still.set_wander(home, 80., 11);

        scene.step_monster_patrols(0.125);
        let first = roaming.transform().borrow().position();
        let distance = Vec3::sub(&first, &home).norm();
        assert!(distance > 0. && distance <= 25. * 0.125 + 0.001);
        assert_eq!(stationary.transform().borrow().position().x, home.x);
        assert_eq!(stationary.transform().borrow().position().z, home.z);

        let outside = Vec3::new(70., 1., 0.);
        roaming.transform().borrow_mut().set_position(&outside);
        let mut motion = roam.monster_roam.get().unwrap();
        motion.velocity = Vec3::new(25., 0., 0.);
        roam.monster_roam.set(Some(motion));
        scene.step_monster_patrols(0.25);
        assert!(roam.monster_roam.get().unwrap().velocity.x < 25.);

        let mut motion = roam.monster_roam.get().unwrap();
        motion.velocity = Vec3::new_zeros();
        roam.monster_roam.set(Some(motion));
        roaming.transform().borrow_mut().set_position(&home);
        roam.set_monster_ai_state(MonsterAiState::Chase);
        scene.step_monster_patrols(1.);
        assert_eq!(roaming.transform().borrow().position().x, home.x);
        roam.set_monster_ai_state(MonsterAiState::Patrol);
        scene.step_monster_patrols(0.125);
        assert!(Vec3::sub(&roaming.transform().borrow().position(), &home).norm() > 0.);
    }
}

#[test]
fn class_zero_monster_stays_at_spawn_but_can_acquire_the_player() {
    let cfg = MonsterSceneConfig {
        attack_range: 10.,
        find_radius_l: 400.,
        ..MonsterSceneConfig::default()
    };
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (scene, actors) = fixture(game);
        let (entity, controller) = &actors[0];
        let role = controller.inner::<RoleController>();
        let home = Vec3::new(0., 0., 0.);
        entity.transform().borrow_mut().set_position(&home);
        role.set_native_yaw(0.);
        role.set_monster_ai(MonsterAiConfig {
            home: [home.x, home.z],
            return_radius: cfg.chase_return_radius(0),
            sight_radius: cfg.find_radius_l,
            walk_speed: cfg.walk_speed(0),
            chase_speed: cfg.attack_speed(1),
        });
        role.set_monster_roam(cfg.walk_range(0), cfg.walk_force, 37);
        assert!(role.monster_roam.get().is_none());
        scene.step_monster_patrols(0.25);
        assert_eq!(entity.transform().borrow().position().z, home.z);

        let (player, _) = &actors[2];
        for (z, expected) in [
            (328., MonsterAiState::Patrol),
            (100., MonsterAiState::Chase),
        ] {
            player
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(0., 0., z));
            scene.step_monsters(1. / 60., player, 1);
            assert_eq!(role.monster_ai().unwrap().1, expected, "{game:?}, z={z}");
        }
        scene.step_monsters(0.2, player, 1);
        assert!(entity.transform().borrow().position().z > home.z);
    }
}

#[test]
fn monster_free_roam_stops_on_blocked_step_until_returning_home() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (mut scene, actors) = fixture(game);
        scene.nav = Rc::new(player_navigation_fixture(
            (0., 0.),
            (0, 0, 4, 4),
            (3, 2, 4, 3),
            0.,
            0,
        ));
        scene.finish_script_initial_navigation();
        let mut clearances = vec![3; 256];
        clearances[2 * 16 + 3] = 0;
        scene
            .script_mutable_navigation_mut()
            .unwrap()
            .sync_layer_clearances(0, &clearances);

        let (entity, controller) = &actors[0];
        let role = controller.inner::<RoleController>();
        let home = Vec3::new(30., 1., 30.);
        entity.transform().borrow_mut().set_position(&home);
        role.set_native_presence(1);
        role.set_native_yaw(90.);
        role.set_monster_ai(MonsterAiConfig {
            home: [home.x, home.z],
            return_radius: 400.,
            sight_radius: 200.,
            walk_speed: 50.,
            chase_speed: 100.,
        });
        role.set_monster_roam(40., 800., 37);
        scene.step_monster_patrols(0.1);
        assert!(entity.transform().borrow().position().x > home.x);

        let before = Vec3::new(35.5, 1., 30.);
        entity.transform().borrow_mut().set_position(&before);
        role.set_native_yaw(90.);
        let mut roam = role.monster_roam.get().unwrap();
        roam.velocity = Vec3::new(25., 0., 0.);
        role.monster_roam.set(Some(roam));
        scene.step_monster_patrols(0.1);
        assert_eq!(
            Vec3::sub(&entity.transform().borrow().position(), &before).norm(),
            0.
        );
        assert_eq!(role.state(), RoleState::Idle);
        assert_eq!(role.monster_ai().unwrap().1, MonsterAiState::Patrol);

        // Opening the cell does not restart retired work.
        clearances[2 * 16 + 3] = 3;
        scene
            .script_mutable_navigation_mut()
            .unwrap()
            .sync_layer_clearances(0, &clearances);
        for _ in 0..60 {
            scene.step_monster_patrols(1. / 60.);
        }
        assert_eq!(
            Vec3::sub(&entity.transform().borrow().position(), &before).norm(),
            0.
        );

        let (player, player_controller) = &actors[2];
        player
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(30., 1., 90.));
        scene.step_monsters(0.1, player, 1);
        assert_eq!(role.monster_ai().unwrap().1, MonsterAiState::Chase);

        player_controller.inner::<RoleController>().set_nav_layer(1);
        scene.step_monsters(0.1, player, 1);
        assert_eq!(role.monster_ai().unwrap().1, MonsterAiState::ReturnHome);
        scene.step_monsters(0.2, player, 1);
        assert_eq!(role.monster_ai().unwrap().1, MonsterAiState::Patrol);
        let returned = entity.transform().borrow().position();
        scene.step_monster_patrols(0.1);
        assert!(Vec3::sub(&entity.transform().borrow().position(), &returned).norm() > 0.);
    }
}

#[test]
fn blocked_monster_checkpoint_recovers_only_roaming_roles_on_blocked_cells() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (mut scene, actors) = fixture(game);
        scene.nav = Rc::new(player_navigation_fixture(
            (0., 0.),
            (0, 0, 4, 4),
            (3, 2, 4, 3),
            0.,
            0,
        ));
        scene.finish_script_initial_navigation();
        let mut clearances = vec![3; 256];
        clearances[2 * 16 + 3] = 0;
        scene
            .script_mutable_navigation_mut()
            .unwrap()
            .sync_layer_clearances(0, &clearances);

        let spawn = Vec3::new(30., 1., 30.);
        let blocked = Vec3::new(42., 1., 30.);
        let passable = Vec3::new(18., 1., 30.);
        let config = MonsterAiConfig {
            home: [spawn.x, spawn.z],
            return_radius: 400.,
            sight_radius: 200.,
            walk_speed: 50.,
            chase_speed: 100.,
        };
        let mut state = PersistentState::new(game.app_name().into());
        scene.bind_role_presence(&mut state);
        for (index, ((entity, controller), position)) in
            actors.iter().zip([blocked, passable, blocked]).enumerate()
        {
            let role = controller.inner::<RoleController>();
            role.set_native_presence(1);
            if index < 2 {
                role.set_monster_ai(config);
                role.set_monster_roam(40., 800., 37);
            }
            entity.transform().borrow_mut().set_position(&position);
            role.set_native_yaw(90.);
            role.set_proc_id(123);
        }
        let saved: PersistentState =
            serde_json::from_value(serde_json::to_value(state).unwrap()).unwrap();

        for (entity, controller) in &actors {
            entity.transform().borrow_mut().set_position(&spawn);
            controller.inner::<RoleController>().set_native_yaw(0.);
            controller.inner::<RoleController>().set_proc_id(0);
        }
        scene.restore_role_presence(&saved).unwrap();
        for ((entity, controller), expected) in actors.iter().zip([spawn, passable, blocked]) {
            let position = entity.transform().borrow().position();
            let role = controller.inner::<RoleController>();
            assert_eq!([position.x, position.z], [expected.x, expected.z]);
            assert!((role.native_yaw() - 90.).abs() < 0.01);
            assert_eq!(role.proc_id(), 123);
        }
        scene.step_monster_patrols(1. / 60.);
        let position = actors[0].0.transform().borrow().position();
        assert!(Vec3::sub(&position, &spawn).norm() > 0.001);
    }
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3_REPLAY_SAVE pointing to a copied blocked-monster save"]
fn blocked_monster_checkpoint_replays_saved_scene() {
    use crate::openpal3::comdef::IScnSceneComponent;

    let saved: PersistentState =
        serde_json::from_slice(&std::fs::read(std::env::var("PAL3_REPLAY_SAVE").unwrap()).unwrap())
            .unwrap();
    let assets = Rc::new(AssetManager::new_for_game(
        super::super::alpha_test_factory(),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3_ASSET_PATH").unwrap(),
            None,
        )),
        crate::GameType::PAL3,
    ));
    let root = assets.load_scn(
        &saved.scene_name().unwrap(),
        &saved.sub_scene_name().unwrap(),
    );
    root.load();
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    let scene = component.inner::<ScnScene>();
    scene.restore_mechanisms(&saved);
    scene.restore_role_presence(&saved).unwrap();
    let nav = scene.script_mutable_navigation().unwrap();
    let candidates: Vec<_> = scene
        .source_role_entities
        .borrow()
        .iter()
        .zip(saved.scene_role_states().unwrap())
        .enumerate()
        .filter_map(|(ordinal, (entity, saved))| {
            let saved = saved?;
            let entity = entity.as_ref()?;
            let rc = RoleController::get_role_controller(entity.clone())?;
            let role = rc.inner::<RoleController>();
            let [x, y, z] = saved.position;
            if saved.presence == 0
                || role.monster_roam.get().is_none()
                || scene.monster_walkable(usize::from(saved.layer), &Vec3::new(x, y, z), Some(&nav))
            {
                return None;
            }
            let position = entity.transform().borrow().position();
            assert!(
                scene.monster_walkable(role.nav_layer(), &position, Some(&nav)),
                "actor {ordinal}"
            );
            Some((ordinal, entity.clone(), position))
        })
        .collect();
    assert!(
        !candidates.is_empty(),
        "the save must contain blocked roaming monsters"
    );
    drop(nav);
    for _ in 0..60 {
        scene.step_monster_patrols(1. / 60.);
    }
    for (ordinal, entity, before) in candidates {
        let after = entity.transform().borrow().position();
        assert!(
            (after.x - before.x).hypot(after.z - before.z) > 1.,
            "actor {ordinal}"
        );
    }
    root.unload();
}

#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH; CPU scenes only"]
fn shipped_monsters_roam_with_or_without_npc_waypoints_in_stand_mode() {
    use crate::openpal3::comdef::IScnSceneComponent;

    for (game, path, maps) in [
        (
            crate::GameType::PAL3,
            "PAL3_ASSET_PATH",
            [("m01", "1"), ("m25", "1"), ("m15", "2")],
        ),
        (
            crate::GameType::PAL3A,
            "PAL3A_ASSET_PATH",
            [("m06", "3"), ("m12", "1"), ("m11", "4")],
        ),
    ] {
        let assets = Rc::new(AssetManager::new_for_game(
            super::super::alpha_test_factory(),
            Rc::new(packfs::init_virtual_fs(std::env::var(path).unwrap(), None)),
            game,
        ));
        let config = load_monster_scene_config(&assets);
        assert_eq!(config.walk_range, [40., 60., 100.]);
        assert_eq!(config.walk_speed, [30., 50., 100.]);
        assert_eq!(config.attack_range, 10.);
        let mut moved = [false; 2];
        for (map, block) in maps {
            let root = assets.load_scn(map, block);
            root.load();
            let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
            let scene = component.inner::<ScnScene>();
            let candidates: Vec<_> = scene
                .source_role_entities
                .borrow()
                .iter()
                .enumerate()
                .filter_map(|(ordinal, entity)| {
                    let entity = entity.as_ref()?;
                    let controller = RoleController::get_role_controller(entity.clone())?;
                    let role = controller.inner::<RoleController>();
                    let source = &scene.scn_file.roles[ordinal];
                    (source.b1 == 2
                        && source.dw58 == 0
                        && role.is_active()
                        && role.monster_roam.get().is_some())
                    .then(|| {
                        let had_waypoint_fallback = source.sce_proc_id == 0
                            && source.patrol_path.iter().any(|point| {
                                (point.x - source.position_x).hypot(point.z - source.position_z)
                                    > 1.
                            })
                            && source.patrol_path.len() >= 2;
                        (
                            entity.clone(),
                            entity.transform().borrow().position(),
                            had_waypoint_fallback,
                        )
                    })
                })
                .collect();
            for _ in 0..60 {
                scene.step_monster_patrols(1. / 60.);
            }
            for (entity, before, had_waypoint_fallback) in candidates {
                let after = entity.transform().borrow().position();
                moved[usize::from(had_waypoint_fallback)] |=
                    (after.x - before.x).hypot(after.z - before.z) > 1.;
            }
            root.unload();
            if moved == [true; 2] {
                break;
            }
        }
        assert_eq!(
            moved, [true; 2],
            "{game:?}: roaming without and with the old waypoint fallback"
        );
    }
}

#[test]
fn patrol_ping_pongs_with_four_second_endpoint_pauses() {
    use super::super::role_controller::{PatrolPhase, RoleState};

    let (scene, instances) = fixture(crate::GameType::PAL3);
    let (entity, rc) = &instances[0];
    let role = rc.inner::<RoleController>();
    let path = vec![
        Vec3::new(0., 0., 0.),
        Vec3::new(0., 0., 10.),
        Vec3::new(0., 0., 20.),
    ];
    entity
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(0., 0., 0.));
    role.set_patrol(path, 10.).unwrap();
    role.set_native_yaw(180.);
    role.idle();

    // A same-cell SCE request may leave an inactive movement slot allocated.
    role.start_script_grid_move(Vec3::new_zeros(), (0, 0), 0);
    assert!(!role.has_active_script_movement());
    scene.step_ambient_patrols(4.);
    assert_eq!(role.patrol_phase(), PatrolPhase::PauseAtStart);
    assert_eq!(role.state(), RoleState::Idle);
    assert_eq!(entity.transform().borrow().position().z, 0.);

    // Crossing 4.0s begins the leg, but steering waits for the next tick.
    scene.step_ambient_patrols(0.125);
    assert_eq!(role.patrol_phase(), PatrolPhase::WalkForward);
    assert_eq!(role.state(), RoleState::Walking);
    assert_eq!(entity.transform().borrow().position().z, 0.);

    // A zero-delta walking tick updates heading from velocity, without translation.
    scene.step_ambient_patrols(0.);
    assert!(role.horizontal_facing().z > 0.999);
    assert_eq!(entity.transform().borrow().position().z, 0.);

    // Travel past the endpoint and stop on the next evaluation without snapping.
    for _ in 0..40 {
        if role.patrol_phase() == PatrolPhase::PauseAtEnd {
            break;
        }
        scene.step_ambient_patrols(0.375);
    }
    assert_eq!(role.patrol_phase(), PatrolPhase::PauseAtEnd);
    assert_eq!(role.state(), RoleState::Idle);
    assert_eq!(entity.transform().borrow().position().z, 22.5);

    // State 2: pauses 4.0s at end in Idle.
    scene.step_ambient_patrols(4.);
    assert_eq!(role.patrol_phase(), PatrolPhase::PauseAtEnd);
    assert_eq!(role.state(), RoleState::Idle);

    // The reverse leg also waits one tick and does not snap to the start.
    scene.step_ambient_patrols(0.125);
    assert_eq!(role.patrol_phase(), PatrolPhase::WalkBackward);
    assert_eq!(role.state(), RoleState::Walking);
    assert_eq!(entity.transform().borrow().position().z, 22.5);

    for _ in 0..40 {
        if role.patrol_phase() == PatrolPhase::PauseAtStart {
            break;
        }
        scene.step_ambient_patrols(0.5);
    }
    assert_eq!(role.patrol_phase(), PatrolPhase::PauseAtStart);
    assert_eq!(role.state(), RoleState::Idle);
    assert_eq!(entity.transform().borrow().position().z, -2.5);
}

#[test]
fn monster_ai_chases_returns_home_and_pauses_on_input_lock() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (scene, instances) = fixture(game);
        let (monster_entity, monster_rc) = &instances[0];
        let monster = monster_rc.inner::<RoleController>();
        monster.set_monster_ai(MonsterAiConfig {
            home: [0., 0.],
            return_radius: 100.,
            sight_radius: 200.,
            walk_speed: 60.,
            chase_speed: 120.,
        });
        monster_entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., 0.));

        // Player inside immediate 120-unit acquisition bubble and within 0.8*return_radius (80).
        let (player_entity, _) = &instances[2];
        player_entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., 60.));

        // Step 0: Locked RoleInput (<= 0) pauses a patrolling monster even inside proximity bubble.
        scene.step_monsters(0.1, player_entity, 0);
        assert_eq!(monster.monster_ai().unwrap().1, MonsterAiState::Paused);
        monster.set_monster_ai_state(MonsterAiState::Patrol);

        // Step 1: Patrol -> Chase via MonsterAcquisition.
        scene.step_monsters(0.1, player_entity, 1);
        assert_eq!(monster.monster_ai().unwrap().1, MonsterAiState::Chase);

        // Step 2: Chase advances monster toward player.
        scene.step_monsters(0.2, player_entity, 1);
        let pos = monster_entity.transform().borrow().position();
        assert!(pos.z > 10., "chasing monster should move toward player");

        // Step 3: Move player beyond tether (> return_radius=100) and chase past tether -> ReturnHome.
        player_entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., 300.));
        for _ in 0..10 {
            scene.step_monsters(0.2, player_entity, 1);
        }
        assert_eq!(monster.monster_ai().unwrap().1, MonsterAiState::ReturnHome);

        // Step 4: Input lock pauses monster; unlocking resumes ReturnHome.
        scene.step_monsters(0.1, player_entity, 0);
        assert_eq!(monster.monster_ai().unwrap().1, MonsterAiState::Paused);
        scene.step_monsters(0.1, player_entity, 1);
        assert_eq!(monster.monster_ai().unwrap().1, MonsterAiState::ReturnHome);

        // Step 5: Returning home reaches home -> Patrol.
        for _ in 0..30 {
            scene.step_monsters(0.2, player_entity, 1);
        }
        assert_eq!(monster.monster_ai().unwrap().1, MonsterAiState::Patrol);
    }
}

#[test]
fn full_role_state_captures_and_restores_28_byte_fields_and_skips_mode_3() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (source, actors) = fixture(game);
        let mut state = PersistentState::new(game.app_name().into());
        state.set_scene_name("fixture".into(), "x".into());
        source.bind_role_presence(&mut state);

        // Role 0 (mode != 3): captures physical XYZ, layer, yaw, proc_id, and low byte of presence.
        let r0 = actors[0].1.inner::<RoleController>();
        r0.set_script_presence(256); // low byte 0
        r0.set_nav_layer(1);
        r0.set_script_pose(super::super::script_movement::ScriptMotionPose {
            physical: Vec3::new(12.5, 0., -44.25),
            ground: Vec3::new(12.5, 3., -44.25),
            logical: Vec3::new(12.5, 4., -44.25),
            previous: Vec3::new(12.5, 0., -44.25),
        });
        r0.set_native_yaw(45.);
        r0.set_proc_id(777);

        // Role 1 (mode == 3): captures logical XYZ.
        let r1 = actors[1].1.inner::<RoleController>();
        r1.set_native_movement_mode(3);
        r1.set_script_presence(-1); // low byte 255
        r1.set_nav_layer(1);
        r1.set_script_pose(super::super::script_movement::ScriptMotionPose {
            physical: Vec3::new(1., 2., 3.),
            ground: Vec3::new(1., 5., 3.),
            logical: Vec3::new(88., 99., 111.),
            previous: Vec3::new(1., 2., 3.),
        });
        r1.set_native_yaw(120.);
        r1.set_proc_id(888);

        let json = serde_json::to_value(&state).unwrap();
        let saved: PersistentState = serde_json::from_value(json).unwrap();
        let states = saved.scene_role_states().unwrap();
        assert!(states[0].is_none());
        let s0 = states[1].unwrap();
        assert_eq!(s0.presence, 0);
        assert_eq!(s0.position, [12.5, 0., -44.25]);
        assert_eq!(s0.layer, 1);
        assert!((s0.yaw - 45.).abs() < 0.01);
        assert_eq!(s0.procedure, 777);

        let s1 = states[2].unwrap();
        assert_eq!(s1.presence, 255);
        assert_eq!(s1.position, [88., 99., 111.]);
        assert_eq!(s1.layer, 1);
        assert!((s1.yaw - 120.).abs() < 0.01);
        assert_eq!(s1.procedure, 888);

        // Restore into a fresh scene where role 1 has destination movement mode 3.
        let (loaded, new_actors) = fixture(game);
        let dst0 = new_actors[0].1.inner::<RoleController>();
        let dst1 = new_actors[1].1.inner::<RoleController>();
        dst1.set_native_movement_mode(3);
        dst1.set_nav_layer(0);
        dst1.set_proc_id(42);
        dst1.set_native_yaw(10.);
        new_actors[1]
            .0
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(5., 6., 7.));

        loaded.restore_role_presence(&saved).unwrap();

        // Role 0 (mode != 3): all fields restored.
        assert_eq!(dst0.presence(), 0);
        assert_eq!(dst0.nav_layer(), 1);
        let dst0_pos = new_actors[0].0.transform().borrow().position();
        assert!((dst0_pos.x - 12.5).abs() < 0.01);
        assert!((dst0_pos.z + 44.25).abs() < 0.01);
        assert!((dst0.native_yaw() - 45.).abs() < 0.01);
        assert_eq!(dst0.proc_id(), 777);

        // Role 1 (destination mode == 3): presence restored, all other fields untouched.
        assert_eq!(dst1.presence(), 255);
        assert_eq!(dst1.nav_layer(), 0);
        assert_eq!(dst1.proc_id(), 42);
        assert!((dst1.native_yaw() - 10.).abs() < 0.01);
        let dst1_pos = new_actors[1].0.transform().borrow().position();
        assert_eq!([dst1_pos.x, dst1_pos.y, dst1_pos.z], [5., 6., 7.]);
    }
}

#[test]
fn pal3a_world_encounter_checks_monster_cell_on_leader_layer() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (mut scene, actors) = field_encounter_fixture(game);
        let nav = Rc::get_mut(&mut scene.nav).unwrap();
        nav.nav_file.maps[0].map[0][1].distance_to_border = 0xff01;
        nav.reset_script_clearances();
        let (monster, monster_controller) = &actors[1];
        let (player, player_controller) = &actors[2];
        let set_position = |entity: &ComRc<IEntity>, x| {
            entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(x, 0., 6.));
        };
        set_position(&actors[0].0, 500.);
        set_position(player, 6.);
        set_position(monster, 12.);
        monster_controller
            .inner::<RoleController>()
            .set_nav_layer(1);
        let admitted = || scene.poll_world_encounter(player, 1, 0).is_some();
        let pal3 = game == crate::GameType::PAL3;
        assert_eq!(admitted(), pal3, "byte 4 is 1 despite a nonzero byte 5");

        set_position(monster, 11.97);
        assert!(admitted(), "the native stride is 12, not the NAV extent");
        set_position(monster, 12.);
        scene.nav.set_script_group_passable(255, true);
        assert!(admitted(), "a live clearance of 2 admits contact");
        scene.nav.set_script_group_passable(255, false);
        assert_eq!(admitted(), pal3, "the current clearance is now zero");

        monster_controller
            .inner::<RoleController>()
            .set_nav_layer(0);
        player_controller.inner::<RoleController>().set_nav_layer(1);
        assert!(admitted(), "use the leader's layer, not the monster's");

        set_position(player, 0.);
        set_position(monster, -11.99);
        assert!(
            admitted(),
            "truncate a negative fractional cell toward zero"
        );
        set_position(monster, -12.);
        assert_eq!(admitted(), pal3, "the monster cell is now out of bounds");
    }
}

fn field_encounter_fixture(
    game: crate::GameType,
) -> (ScnScene, Vec<(ComRc<IEntity>, ComRc<IRoleController>)>) {
    let (mut scene, actors) = fixture(game);
    scene.nav = Rc::new(player_navigation_fixture(
        (0., 0.),
        (0, 0, 0, 0),
        (0, 0, 0, 0),
        0.,
        0,
    ));
    (scene, actors)
}

#[test]
fn dungeon_party_overlap_leaves_monster_contact_for_battle() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (mut scene, actors) = field_encounter_fixture(game);
        let (npc, npc_owner) = &actors[0];
        let (monster, monster_owner) = &actors[1];
        let (player, player_owner) = &actors[2];
        player.set_name("ROLE_0");
        scene.scn_file.roles[1].b1 = 1;
        scene.finish_script_initial_navigation();
        let place = |entity: &ComRc<IEntity>, x| {
            entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(x, 1., 60.));
        };
        let player_x = || player.transform().borrow().position().x;
        for (owner, kind) in [(npc_owner, 1), (monster_owner, 2), (player_owner, 0xff)] {
            let role = owner.inner::<RoleController>();
            role.set_native_presence(1);
            role.set_script_height_navigation(scene.nav.clone());
            role.set_script_movement_source(kind, 0);
        }

        scene.scn_file.scene_type = 2;
        place(player, 60.);
        place(monster, 65.);
        place(npc, 100.);
        scene.step_role_overlap();
        assert_eq!(player_x(), 60., "{game:?}: dungeon monster must not push");
        let trigger = scene
            .poll_world_encounter(player, 1, 0)
            .expect("overlap must still admit battle");
        assert_eq!(trigger.source_ordinal, 2);

        place(monster, 100.);
        place(npc, 65.);
        scene.step_role_overlap();
        if game == crate::GameType::PAL3A {
            assert!(player_x() < 60., "PAL3A still separates ordinary NPCs");
        } else {
            assert_eq!(player_x(), 60., "PAL3 skips dungeon party separation");
        }

        scene.scn_file.scene_type = 0;
        place(player, 60.);
        place(npc, 100.);
        place(monster, 65.);
        for (counter, tracked) in [(0, false), (-1, false), (1, true)] {
            scene.update_role_overlap_admission(counter, tracked);
            scene.step_role_overlap();
            assert_eq!(
                player_x(),
                60.,
                "{game:?}: blocked overlap ({counter}, {tracked})"
            );
        }
        scene.update_role_overlap_admission(1, false);
        scene.step_role_overlap();
        assert!(player_x() < 60., "{game:?}: preserve non-dungeon overlap");
    }
}

#[test]
fn world_encounter_poll_detects_contact_respects_blockers_and_retires_owner() {
    use crate::openpal3::combat::encounters::EncounterApproach;
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (scene, instances) = field_encounter_fixture(game);
        // instances[0] is source ordinal 1 (monster b1 == 2),
        // instances[1] is source ordinal 2 (monster b1 == 2),
        // instances[2] is source ordinal 3 (NPC b1 == 1).
        let (other_monster, _) = &instances[0];
        let (monster, monster_rc) = &instances[1];
        let (player, _) = &instances[2];

        other_monster
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(500., 0., 0.));
        // Place monster at origin facing +Z, player behind monster at z = -15 facing +Z.
        monster
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., 0.))
            .look_at(&Vec3::new(0., 0., 100.));
        player
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., -100.))
            .look_at(&Vec3::new(0., 0., 100.));
        assert!(scene.poll_world_encounter(player, 1, 0).is_none());

        // Within combined default contact radii (12 + 12 = 24), distance = 15 >= 12.
        player
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., -15.))
            .look_at(&Vec3::new(0., 0., 100.));

        // Blocked by RoleInput counter <= 0 or active script wait.
        assert!(scene.poll_world_encounter(player, 0, 0).is_none());
        assert!(scene.poll_world_encounter(player, 1, 1).is_none());

        // Unblocked contact behind monster yields PartyBehind and captures source ordinal 2.
        let trigger = scene
            .poll_world_encounter(player, 1, 0)
            .expect("expected world encounter contact");
        assert_eq!(trigger.source_ordinal, 2);
        assert_eq!(trigger.count, 1);
        assert_eq!(trigger.palette, [7301, 0, 0]);
        assert_eq!(trigger.approach, EncounterApproach::PartyBehind);

        // GameOver preserves monster presence; ContinueStory retires it so next poll returns None.
        trigger.owner.finish(BattleReturn::GameOver);
        assert!(monster_rc.inner::<RoleController>().is_active());
        let retry = scene
            .poll_world_encounter(player, 1, 0)
            .expect("monster should remain active after GameOver");
        retry.owner.finish(BattleReturn::ContinueStory {
            restore_input: true,
        });
        assert!(!monster_rc.inner::<RoleController>().is_active());
        assert!(scene.poll_world_encounter(player, 1, 0).is_none());
    }
}

#[test]
fn world_encounter_poll_uses_live_script_logical_height_for_vertical_gate() {
    use crate::openpal3::scene::ScriptMotionPose;
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (scene, instances) = field_encounter_fixture(game);
        let (other_monster, _) = &instances[0];
        let (monster, monster_rc) = &instances[1];
        let (player, player_rc) = &instances[2];

        other_monster
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(500., 0., 0.));

        let monster_pos = Vec3::new(0., 0., 0.);
        let elevated_player = Vec3::new(0., 80., -15.);
        monster_rc
            .inner::<RoleController>()
            .set_script_pose(ScriptMotionPose {
                physical: monster_pos,
                ground: monster_pos,
                logical: Vec3::new(0., 1., 0.),
                previous: monster_pos,
            });
        player_rc
            .inner::<RoleController>()
            .set_script_pose(ScriptMotionPose {
                physical: elevated_player,
                ground: elevated_player,
                logical: elevated_player,
                previous: elevated_player,
            });

        // Despite flat NAV height = 0, live script_pose logical.y difference (79 > 30) blocks contact.
        assert!(
            scene.poll_world_encounter(player, 1, 0).is_none(),
            "vertical logical height mismatch must block encounter contact ({})",
            game.config_key()
        );

        // Once both actors share the same elevated logical height, contact succeeds.
        let matching_monster = Vec3::new(0., 80., 0.);
        monster_rc
            .inner::<RoleController>()
            .set_script_pose(ScriptMotionPose {
                physical: matching_monster,
                ground: matching_monster,
                logical: matching_monster,
                previous: matching_monster,
            });
        assert!(
            scene.poll_world_encounter(player, 1, 0).is_some(),
            "matching elevated logical heights must admit encounter contact ({})",
            game.config_key()
        );

        // External player movement to a different elevation must refresh script_pose instead of leaving stale logical.y.
        let lowered_player = Vec3::new(0., 0., -15.);
        player
            .transform()
            .borrow_mut()
            .set_position(&lowered_player);
        player_rc
            .inner::<RoleController>()
            .sync_external_position(lowered_player);
        assert!(
            scene.poll_world_encounter(player, 1, 0).is_none(),
            "sync_external_position must refresh stale script_pose height and block mismatched contact ({})",
            game.config_key()
        );
        let _ = monster;
    }
}

#[test]
fn encounter_approach_follows_look_at_forward_for_enemies_behind() {
    use crate::openpal3::combat::encounters::EncounterApproach;
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (scene, instances) = field_encounter_fixture(game);
        let (monster, _) = &instances[0];
        let (other_monster, _) = &instances[1];
        let (player, _) = &instances[2];

        other_monster
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(500., 0., 0.));

        // EnemiesBehind: monster at (0,0,0) facing +Z approaches player at (0,0,15) also facing +Z.
        monster
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., 0.))
            .look_at(&Vec3::new(0., 0., 100.));
        player
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., 15.))
            .look_at(&Vec3::new(0., 0., 100.));
        let trigger = scene
            .poll_world_encounter(player, 1, 0)
            .expect("expected contact from behind player");
        assert_eq!(
            trigger.approach,
            EncounterApproach::EnemiesBehind,
            "monster facing +Z behind player facing +Z must yield EnemiesBehind ({})",
            game.config_key()
        );
    }
}

#[test]
fn repel_flees_away_from_player_and_returns_home_past_sight_threshold() {
    use crate::openpal3::{
        scene::role_controller::{MonsterAiConfig, MonsterAiState},
        states::persistent_state::EncounterHelpers,
    };

    let (scene, instances) = fixture(crate::GameType::PAL3);
    let (other_monster, _) = &instances[0];
    let (monster, monster_rc) = &instances[1];
    let (player, _) = &instances[2];

    other_monster
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(500., 0., 0.));
    monster
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(0., 0., 50.));
    player
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(0., 0., 0.));

    let ctrl = monster_rc.inner::<RoleController>();
    ctrl.set_monster_ai(MonsterAiConfig {
        home: [0., 50.],
        return_radius: 400.,
        sight_radius: 100.,
        walk_speed: 80.,
        chase_speed: 120.,
    });
    ctrl.set_monster_ai_state(MonsterAiState::Chase);

    let helpers = EncounterHelpers {
        repel: true,
        ..Default::default()
    };

    // Within sight_radius * 1.4 (140): monster must run AWAY from player (+Z), not stand idle.
    scene.step_monsters_with_helpers(0.5, player, 1, helpers);
    let pos_after_flee = monster.transform().borrow().position();
    assert!(
        pos_after_flee.z > 50. + 50.,
        "repel should flee away from player (+Z), got z={}",
        pos_after_flee.z
    );
    assert_eq!(ctrl.monster_ai().unwrap().1, MonsterAiState::Chase);

    // Once distance exceeds sight_radius * 1.4 (140), monster transitions to ReturnHome.
    scene.step_monsters_with_helpers(0.5, player, 1, helpers);
    scene.step_monsters_with_helpers(0.016, player, 1, helpers);
    assert_eq!(ctrl.monster_ai().unwrap().1, MonsterAiState::ReturnHome);
}

#[test]
fn world_encounter_poll_blocks_when_player_plays_native_action_c04() {
    for game in [crate::GameType::PAL3, crate::GameType::PAL3A] {
        let (scene, instances) = field_encounter_fixture(game);
        let (other_monster, _) = &instances[0];
        let (monster, _) = &instances[1];
        let (player, player_rc) = &instances[2];

        other_monster
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(500., 0., 0.));
        monster
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., 0.));
        player
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., -15.));

        let player_ctrl = player_rc.inner::<RoleController>();
        let dummy_clip = player_ctrl.active_animation();

        // Playing `c04` maps to native `player_action == 4` and blocks world encounters.
        player_ctrl.play_anim_mesh(
            "c04".into(),
            dummy_clip.clone(),
            RoleAnimationRepeatMode::Repeat(1),
        );
        assert_eq!(player_ctrl.native_action_index(), 4);
        assert!(
            scene.poll_world_encounter(player, 1, 0).is_none(),
            "world encounter must be blocked while player plays c04 ({})",
            game.app_name()
        );

        // Returning to `c01` (`player_action == 0`) restores normal encounter admission.
        player_ctrl.play_anim_mesh("c01".into(), dummy_clip, RoleAnimationRepeatMode::Loop);
        assert_eq!(player_ctrl.native_action_index(), 0);
        assert!(
            scene.poll_world_encounter(player, 1, 0).is_some(),
            "world encounter should resume once player returns to c01 ({})",
            game.app_name()
        );
    }
}
#[test]
#[ignore = "requires PAL3A_ASSET_PATH"]
fn shipped_pal3a_opening_script_route_reaches_its_destination() {
    use crate::{GameType, openpal3::comdef::IScnSceneComponent};

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(super::super::mechanism_tests::UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        GameType::PAL3A,
    ));
    let root = assets.load_scn("q01", "q01");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    let start = Vec3::new(993.7831, 0.9998698, -2982.0264);
    let goal = (149, 60);
    let route = scene
        .find_script_route(0, start, goal, 2, start.y)
        .unwrap()
        .unwrap();
    assert_eq!(
        scene.nav.role_cell(0, route.points().last().unwrap()),
        Some(goal)
    );
}

#[test]
#[ignore = "requires PAL3A_ASSET_PATH"]
fn shipped_pal3a_m10_height_blockers_publish_navigation_footprints() {
    use crate::{GameType, openpal3::comdef::IScnSceneComponent};

    let assets = Rc::new(AssetManager::new_for_game(
        Rc::new(super::super::mechanism_tests::UnusedFactory),
        Rc::new(packfs::init_virtual_fs(
            std::env::var("PAL3A_ASSET_PATH").unwrap(),
            None,
        )),
        GameType::PAL3A,
    ));
    let root = assets.load_scn("m10", "2");
    let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
    component.on_loading();
    let component = component.query_interface::<IScnSceneComponent>().unwrap();
    let scene = component.inner::<ScnScene>();
    let nav = scene.script_mutable_navigation().unwrap();
    let mut checked = 0;
    let mut height_sensitive = 0;
    for (slot, node) in scene.scn_file.nodes.iter().enumerate() {
        if node.node_type != 51 {
            continue;
        }
        let object = nav.object(slot).unwrap();
        let half_height = object.model_box.as_ref().unwrap().size.y * 0.5;
        assert!(half_height > 0.);
        let [x0, z0, x1, z1] = object.footprint.as_ref().unwrap().bounds;
        let grid = nav.grid(object.layer).unwrap();
        let cell = (z0..=z1)
            .flat_map(|z| (x0..=x1).map(move |x| (x, z)))
            .filter(|&cell| grid.object_at(cell) == Some(slot as u8))
            .min_by_key(|&(x, z)| nav.cell(object.layer, x, z).unwrap().clearance)
            .expect("authored blocker must own a live path cell");
        let y = object.position.y;
        let admitted = |height| {
            nav.actor_path_cell(object.layer, cell, 2, height)
                .unwrap()
                .walkable
        };
        assert!(object.predicate.active);
        let passes_inside = object.predicate.pass_state
            && nav.cell(object.layer, cell.0, cell.1).unwrap().clearance >= 2;
        assert_eq!(admitted(y), passes_inside, "blocker {}", node.index);
        height_sensitive += usize::from(!passes_inside);
        assert!(admitted(y - half_height - 1.));
        assert!(admitted(y + half_height + 1.));
        checked += 1;
    }
    assert_eq!(checked, 6);
    assert!(height_sensitive > 0);

    for (from, to, admits) in [((236, 52), (235, 52), false), ((224, 46), (225, 46), true)] {
        let slot = nav.grid(0).unwrap().object_at(to).unwrap();
        assert_eq!(scene.scn_file.nodes[usize::from(slot)].index, 6);
        assert!(!nav.cell(0, to.0, to.1).unwrap().walkable);
        let mut start = scene.nav.role_grid_position(0, from).unwrap();
        start.y = scene.nav.role_ground_height(0, &start) + 1.;
        let result = scene.player_movement_target(
            0,
            start,
            Vec3::new((to.0 - from.0) as f32, 0., 0.),
            0.06,
            Some(200.),
            false,
            None,
        );
        assert_eq!(
            result.and_then(|point| scene.nav.role_cell(0, &point)),
            admits.then_some(to)
        );
    }
}
#[test]
#[ignore = "requires PAL3_ASSET_PATH and PAL3A_ASSET_PATH"]
fn shipped_type_one_room_reentry_resets_npcs_and_keeps_claimed_pickups() {
    use crate::{GameType, openpal3::comdef::IScnSceneComponent};

    for (game, env, map, town, room, enter, exit, town_pickup) in [
        (
            GameType::PAL3,
            "PAL3_ASSET_PATH",
            "q01",
            "b",
            "bn01a",
            163,
            164,
            36,
        ),
        (
            GameType::PAL3A,
            "PAL3A_ASSET_PATH",
            "q05",
            "q05",
            "n01",
            1001,
            1002,
            23,
        ),
    ] {
        let assets = Rc::new(AssetManager::new_for_game(
            Rc::new(super::super::mechanism_tests::UnusedFactory),
            Rc::new(packfs::init_virtual_fs(std::env::var(env).unwrap(), None)),
            game,
        ));
        let sce = assets.load_sce(map);
        let mut state = PersistentState::new(game.app_name().into());
        let mut original_roles = [None, None];
        for (visit, (block, kind, proc, destination, pickup)) in [
            (town, 0, enter, room, town_pickup),
            (room, 1, exit, town, 2),
            (town, 0, enter, room, town_pickup),
            (room, 1, exit, town, 2),
        ]
        .into_iter()
        .enumerate()
        {
            let root = assets.load_scn_deferred(map, block);
            root.load();
            let component = root.get_component(IScnSceneComponent::uuid()).unwrap();
            let component = component.query_interface::<IScnSceneComponent>().unwrap();
            let scene = component.inner::<ScnScene>();
            assert!((0..1000).any(|_| scene.advance_loading() == 1.));
            assert_eq!(scene.scene_type(), kind);
            assert!(
                scene.scn_file.nodes.iter().any(|node| {
                    node.active != 0
                        && node.sce_proc_id == proc
                        && node.node_type == if kind == 0 { 14 } else { 0 }
                }),
                "{game:?} {map}/{block} must link to procedure {proc}"
            );
            let mut load_scene = vec![63, 0, 0, 0];
            for name in [destination, map] {
                load_scene.extend_from_slice(&((name.len() + 1) as u16).to_le_bytes());
                load_scene.extend_from_slice(name.as_bytes());
                load_scene.push(0);
            }
            assert!(
                sce.procs[&proc]
                    .inst
                    .windows(load_scene.len())
                    .any(|bytes| bytes.eq_ignore_ascii_case(&load_scene))
            );

            scene.restore_mechanisms(&state);
            state.set_scene_name(map.into(), block.into());
            assert!(state.scene_role_presence().is_none());
            assert!(state.scene_role_states().is_none());
            scene.bind_role_presence(&mut state);
            let (entity, role) = scene
                .source_role_entities
                .borrow()
                .iter()
                .flatten()
                .find_map(|entity| {
                    let role = RoleController::get_role_controller(entity.clone())?;
                    let controller = role.inner::<RoleController>();
                    (controller.presence() != 0 && !controller.is_field_monster())
                        .then(|| (entity.clone(), role))
                })
                .expect("fixture needs a present ordinary NPC");
            let controller = role.inner::<RoleController>();
            let position = entity.transform().borrow().position();
            let mut mechanisms = scene.mechanisms.borrow_mut();
            let pickup = mechanisms
                .iter_mut()
                .find(|item| item.id == pickup)
                .unwrap();
            assert_eq!(pickup.kind, 24);
            if visit < 2 {
                original_roles[kind as usize] =
                    Some((entity.name(), controller.presence(), position));
                let moved = Vec3::add(&position, &Vec3::new(36., 0., -24.));
                entity.transform().borrow_mut().set_position(&moved);
                controller.sync_external_position(moved);
                controller.set_native_presence(0);
                assert!(pickup.claim_pickup());
            } else {
                let (name, presence, original) = original_roles[kind as usize].as_ref().unwrap();
                assert_eq!(&entity.name(), name);
                assert_eq!(controller.presence(), *presence);
                assert!(Vec3::sub(&position, original).norm2() < 0.0001);
                assert!(pickup.pickup_claimed(), "{game:?} {map}/{block}");
                assert!(
                    !pickup.claim_pickup(),
                    "returning must not award the pickup twice"
                );
            }
            drop(mechanisms);
            scene.snapshot_mechanisms(&mut state);
            root.unload();
        }
    }
}
