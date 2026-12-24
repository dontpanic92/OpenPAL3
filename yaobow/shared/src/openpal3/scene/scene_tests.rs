use super::*;
use crate::openpal3::combat::lifecycle::{BattleOutcome, BattleReturn, StoryBattleLifecycle};
use crate::openpal3::loaders::scn_loader::ScnRole;
use radiance::{
    comdef::IComponent,
    scene::{CoreEntity, CoreScene},
};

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
        for (entity, owner) in &actors {
            let role = owner.inner::<RoleController>();
            role.set_script_height_navigation(scene.nav.clone());
            role.set_native_presence(1);
            entity
                .transform()
                .borrow_mut()
                .set_position(&Vec3::new(60., 1., 60.));
        }
        let (first, owner) = &actors[0];
        let role = owner.inner::<RoleController>();
        role.set_script_movement_source(0xff, 0);
        actors[1].1.inner::<RoleController>().walk();
        actors[2].1.inner::<RoleController>().set_native_presence(0);
        actors[1]
            .0
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(65., 1., 60.));
        scene.on_updating(0.);
        assert!(first.transform().borrow().position().x < 60.);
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
        scene.step_ambient_patrols(1.);
        let position = entity.transform().borrow().position();
        assert_eq!([position.x, position.y, position.z], [66., 1., 30.]);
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
END
BEGIN, monster
WalkRangeS $110&
WalkRangeM $220&
WalkRangeL $330&
WalkSpeedS $40&
WalkSpeedM $60&
WalkSpeedL $80&
FindRadiusL $260&
AttackSpeedS $95&
AttackSpeedM $125&
AttackSpeedL $155&
AttackRange $1.75&
END
";
    let cfg = parse_monster_scene_config(sample);
    assert_eq!(cfg.npc_walk_speed, 100.);
    assert_eq!(cfg.walk_range, [110., 220., 330.]);
    assert_eq!(cfg.walk_speed, [40., 60., 80.]);
    assert_eq!(cfg.find_radius_l, 260.);
    assert_eq!(cfg.attack_speed, [95., 125., 155.]);
    assert_eq!(cfg.attack_range, 1.75);
    assert_eq!(cfg.walk_range(0), 0.);
    assert_eq!(cfg.walk_range(2), 220.);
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
