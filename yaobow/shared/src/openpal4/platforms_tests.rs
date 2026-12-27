use super::*;
use radiance::rendering::{
    ComponentFactory, MaterialDef, RenderObjectHandle, RenderTarget, RenderingComponent, Texture,
    TextureDef, VertexBuffer, VideoPlayer,
};
use radiance::{math::Transform, scene::CoreEntity};
use std::rc::Rc;

#[test]
fn leap_needs_a_descending_support_crossing_before_landing_animation_can_unlock_walk() {
    use crate::openpal4::{
        game_context::Pal4GameContext,
        leap::{Leap, LeapInput, LeapStep},
    };

    let scene = Pal4Scene::new_empty();
    let context = Pal4GameContext::create(scene.scene.clone());
    let game = context.inner::<Pal4GameContext>();
    game.set_player_diameters([80.; 4]);
    let floor = radiance::debug::create_box_entity(Rc::new(UnrenderedFactory(false)));
    floor
        .transform()
        .borrow_mut()
        .scale_local(&Vec3::new(100., 1., 100.));
    scene
        .scene
        .collision_world()
        .inner::<CollisionWorldComponent>()
        .attach_static_floor(&floor);

    let mut leap = Leap::default();
    leap.override_enabled = true;
    let start = Vec3::new(0., 3., 0.);
    let forward = Vec3::new(0., 0., 1.);
    assert!(matches!(
        leap.step(game, 0, start, forward, None, 0.05, LeapInput::Held, || {
            false
        }),
        LeapStep::Walk
    ));
    let preview = leap.preview_ground().unwrap();
    assert_eq!([preview.x, preview.y, preview.z], [0., start.y, 100.]);
    assert!(matches!(
        leap.step(
            game,
            0,
            start,
            forward,
            None,
            0.05,
            LeapInput::Release,
            || false
        ),
        LeapStep::Takeoff
    ));
    assert!(leap.preview_ground().is_none());
    assert!(matches!(
        leap.step(game, 0, start, forward, None, 0., LeapInput::Idle, || false),
        LeapStep::Hold
    ));
    let mut pos = start;
    for frame in 1..=20 {
        match leap.step(game, 0, pos, forward, None, 0.05, LeapInput::Idle, || false) {
            LeapStep::Airborne(to) => pos = to,
            LeapStep::Land(hit) => {
                assert!(frame >= 18, "should not land while passing above the floor");
                assert!((hit.y - start.y).abs() < 0.001);
                assert!((100.0..110.0).contains(&hit.z));
                assert!(matches!(
                    leap.step(game, 0, hit, forward, None, 0.05, LeapInput::Idle, || false),
                    LeapStep::Hold
                ));
                assert!(matches!(
                    leap.step(game, 0, hit, forward, None, 0.05, LeapInput::Idle, || true),
                    LeapStep::Walk
                ));
                return;
            }
            _ => panic!("unexpected leap phase before landing"),
        }
    }
    panic!("did not sweep onto the floor");
}

#[test]
fn leap_selects_collision_by_flight_support_after_releasing_platform_carry() {
    use crate::openpal4::{
        game_context::{MovementEvfKind, Pal4GameContext},
        leap::{Leap, LeapInput, LeapStep},
    };

    let start = Vec3::new(0., 0., -25.);
    let forward = Vec3::new(0., 0., 1.);
    for floating in [false, true] {
        let context = Pal4GameContext::create(Pal4Scene::new_empty().scene);
        let game = context.inner::<Pal4GameContext>();
        game.set_player_diameters([80.; 4]);
        let ride = game.platform_rider();
        if floating {
            *ride.borrow_mut() = Some(PlatformRide {
                platform: CoreEntity::create("support".into(), true),
                leader: 0,
                position: Vec3::new(0., 0., 0.),
                yaw: 0.,
                rider_position: start,
            });
        }
        game.attach_movement_evf(
            0,
            MovementEvfKind::Script("entry".into()),
            vec![
                Vec3::new(-100., 0., -6.),
                Vec3::new(-100., 100., -6.),
                Vec3::new(100., 100., -6.),
                Vec3::new(100., 0., -6.),
            ],
            vec![0, 1, 2, 0, 2, 3],
        );
        let mut leap = Leap::default();
        leap.override_enabled = true;
        leap.step(game, 0, start, forward, None, 0.05, LeapInput::Held, || {
            false
        });
        assert!(matches!(
            leap.step(
                game,
                0,
                start,
                forward,
                None,
                0.05,
                LeapInput::Release,
                || false
            ),
            LeapStep::Takeoff
        ));
        assert!(ride.borrow().is_none());
        assert!(matches!(
            leap.step(
                game,
                0,
                start,
                forward,
                Some(Vec3::new(0., 40., -25.)),
                0.05,
                LeapInput::Idle,
                || false,
            ),
            LeapStep::Airborne(_)
        ));
        let events = game.take_pending_events();
        if floating {
            assert!(events.is_empty());
        } else {
            assert_eq!(events, ["entry"]);
        }
    }
}

pub(in crate::openpal4) struct UnrenderedFactory(pub bool);

struct TestTexture(u32, u32);
impl Texture for TestTexture {
    fn width(&self) -> u32 {
        self.0
    }

    fn height(&self) -> u32 {
        self.1
    }
}

impl ComponentFactory for UnrenderedFactory {
    fn supports_camera_clip(&self) -> bool {
        self.0
    }
    fn create_texture(&self, _: &TextureDef) -> Box<dyn Texture> {
        unreachable!()
    }
    fn create_imgui_texture(
        &self,
        _: &[u8],
        _: u32,
        width: u32,
        height: u32,
        _: Option<imgui::TextureId>,
    ) -> (Box<dyn Texture>, imgui::TextureId) {
        (
            Box::new(TestTexture(width, height)),
            imgui::TextureId::new(0),
        )
    }
    fn remove_imgui_texture(&self, _: Option<imgui::TextureId>) {}
    fn create_render_object(
        &self,
        vertices: VertexBuffer,
        _: Vec<u32>,
        _: &MaterialDef,
        _: bool,
    ) -> RenderObjectHandle {
        struct CpuObject(RefCell<VertexBuffer>);
        impl radiance::rendering::RenderObject for CpuObject {
            fn update_vertices(&self, updater: &dyn Fn(std::cell::RefMut<VertexBuffer>)) {
                updater(self.0.borrow_mut());
            }
        }
        RenderObjectHandle::from_dyn(Rc::new(CpuObject(RefCell::new(vertices))))
    }
    fn create_rendering_component(&self, objects: Vec<RenderObjectHandle>) -> RenderingComponent {
        let mut component = RenderingComponent::new();
        for object in objects {
            component.push_render_object(object);
        }
        component
    }
    fn create_video_player(&self) -> Box<VideoPlayer> {
        Box::new(VideoPlayer::new())
    }
    fn create_render_target(&self, _: u32, _: u32) -> Box<dyn RenderTarget> {
        unreachable!()
    }
}

#[test]
fn camera_clip_setting_switches_scene_cutoff_between_1200_and_1800() {
    use crate::openpal4::states::persistent_state::Pal4PersistentState;
    use radiance::{
        comdef::{IEntityExt, IStaticMeshComponent},
        components::mesh::{Geometry, StaticMeshComponent},
        rendering::{MaterialDef, TEXTURED_NO_LIGHT_PROGRAM},
    };
    let mut state = Pal4PersistentState::new("OpenPAL4".into());
    assert_eq!(state.gameplay_setting(3), 1);
    assert_eq!(state.camera_clip_distance(), 1200.);
    state.set_gameplay_setting(3, 0);
    assert_eq!(state.camera_clip_distance(), 1800.);
    state.set_gameplay_setting(3, 1);
    assert_eq!(state.camera_clip_distance(), 1200.);

    let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory(true));
    let make_mesh = |name: &str, clipped: bool| {
        let entity = CoreEntity::create(name.into(), true);
        let geometry = Geometry::new(
            &[
                Vec3::new(-4., 0., -4.),
                Vec3::new(-4., 0., 4.),
                Vec3::new(4., 0., 0.),
            ],
            None,
            &[],
            vec![0, 1, 2],
            MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM).build(),
        );
        let mesh = StaticMeshComponent::new(entity.clone(), vec![geometry], factory.clone());
        mesh.set_model_sphere(radiance::math::BoundingSphere {
            center: [1., 2., 3.],
            radius: 0.,
        });
        let com = crosscom::ComRc::<IStaticMeshComponent>::from_object(mesh);
        if clipped {
            assert!(com.inner::<StaticMeshComponent>().enable_camera_clip(1200.));
        }
        entity.add_component(IStaticMeshComponent::uuid(), com.query_interface().unwrap());
        entity.add_tag(crate::openpal4::scene::TAG_OBJECT);
        (entity, com)
    };
    let (clipped_entity, clipped_mesh) = make_mesh("clipped", true);
    let (plain_entity, plain_mesh) = make_mesh("plain", false);
    let scene = Pal4Scene::new_empty();
    scene.scene.add_entity(clipped_entity.clone());
    scene.scene.add_entity(plain_entity);
    let world = scene.scene.collision_world();
    let world = world.inner::<CollisionWorldComponent>();
    assert!(world.attach_dynamic_collider(&clipped_entity));
    let support_depth = || {
        world
            .dynamic_floor_hit(&Vec3::new(0., 5., 0.))
            .map(|(_, depth)| depth)
    };
    assert_eq!(support_depth(), Some(5.));

    scene.sync_camera_clip_distance(1800.);
    assert_eq!(support_depth(), Some(5.));
    assert_eq!(
        clipped_mesh
            .inner::<StaticMeshComponent>()
            .camera_clip_distance(),
        Some(1800.)
    );
    assert_eq!(
        plain_mesh
            .inner::<StaticMeshComponent>()
            .camera_clip_distance(),
        None
    );
    scene.sync_camera_clip_distance(1200.);
    assert_eq!(support_depth(), Some(5.));
    assert_eq!(
        clipped_mesh
            .inner::<StaticMeshComponent>()
            .camera_clip_distance(),
        Some(1200.)
    );
    assert_eq!(
        plain_mesh
            .inner::<StaticMeshComponent>()
            .camera_clip_distance(),
        None
    );
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_m17_item_controllers_require_all_rendered_targets_before_admission() {
    use crate::loaders::dff::{DffLoaderConfig, create_entity_from_dff_model};
    use crate::scripting::angelscript::ScriptModule;
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    use radiance::input::{Axis, AxisState, InputEngine, Key, KeyState, SyntheticInputBridge};
    use std::cell::RefCell;
    struct Input;
    impl InputEngine for Input {
        fn get_key_state(&self, _: Key) -> KeyState {
            KeyState::default()
        }
        fn get_axis_state(&self, _: Axis) -> AxisState {
            AxisState::default()
        }
    }
    let input = |pressed| {
        let bridge = SyntheticInputBridge::new(Rc::new(RefCell::new(Input)));
        if pressed {
            bridge.tap(Key::F);
        }
        Rc::new(RefCell::new(bridge)) as Rc<RefCell<dyn InputEngine>>
    };
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let gob = GobFile::read(&mut std::io::Cursor::new(
        vfs.read_to_end("/gamedata/scenedata/M17/5/GameObjs.gob")
            .unwrap(),
    ))
    .unwrap();
    let mut module =
        ScriptModule::read_from_buffer(&vfs.read_to_end("/gamedata/script/M17.csb").unwrap())
            .unwrap();
    let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory(false));
    let mut config = DffLoaderConfig::new(&crate::loaders::Pal4TextureResolver);
    config.ignore_root_frame_translation = true;
    let mut scene = Pal4Scene::new_empty();
    scene.player_interaction_diameters[0] = 80.;
    let mut missing = None;
    for (entry, kind) in gob.entries.iter().zip(&gob.header.object_types) {
        let name = entry.name.to_string().unwrap();
        if !["blue", "red", "yellow"].contains(&name.as_str())
            && !["blueBall", "redBall", "yellowBall"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
        {
            continue;
        }
        let path = format!(
            "/{}{}.dff",
            entry.folder.to_string().unwrap(),
            entry.file_name.to_string().unwrap()
        )
        .replace('\\', "/");
        let entity =
            create_entity_from_dff_model(&factory, &vfs, path, name.clone(), true, &config)
                .unwrap();
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::from(entry.position));
        entity.update_world_transform(&Transform::new());
        entity.add_tag(super::super::scene::TAG_OBJECT);
        let component = Pal4ObjectComponent::create(
            entry.clone(),
            *kind,
            *entity.transform().borrow().matrix(),
        );
        entity.add_component(
            super::super::comdef::IPal4ObjectComponent::uuid(),
            component.query_interface().unwrap(),
        );
        if name.contains("Ball") {
            entity.set_visible(false);
            entity.set_enabled(false);
            assert!(!super::super::mechanisms::activation_target(&entity));
        }
        if name == "blueBall03" {
            missing = Some(entity);
        } else {
            scene.scene.add_entity(entity);
        }
    }
    super::super::item_activation::admit(&scene.scene, &module, true);
    let blue = scene.get_object("blue").unwrap();
    let component = object_component(&blue).unwrap();
    let controller = component
        .inner::<Pal4ObjectComponent>()
        .item_activation
        .as_ref()
        .unwrap();
    assert!(!controller.borrow().available());
    assert!(
        !object_component(&scene.get_object("blueBall01").unwrap())
            .unwrap()
            .inner::<Pal4ObjectComponent>()
            .static_activation
            .get()
    );
    scene.scene.add_entity(missing.unwrap());
    module
        .functions
        .retain(|function| function.name != "func7001");
    super::super::item_activation::admit(&scene.scene, &module, true);
    assert!(!controller.borrow().available(), "callback is required");
    module = ScriptModule::read_from_buffer(&vfs.read_to_end("/gamedata/script/M17.csb").unwrap())
        .unwrap();
    super::super::item_activation::admit(&scene.scene, &module, true);
    assert!(
        !controller.borrow().available(),
        "the original callback still needs real effects and its complete lift"
    );
    for color in ["blue", "red", "yellow"] {
        let source = scene.get_object(color).unwrap();
        let source_component = object_component(&source).unwrap();
        let program = source_component
            .inner::<Pal4ObjectComponent>()
            .item_activation
            .as_ref()
            .unwrap();
        assert!(!program.borrow().available());
        program.borrow_mut().ready = true;
        assert!(
            object_component(&source)
                .unwrap()
                .inner::<Pal4ObjectComponent>()
                .item_activation
                .as_ref()
                .unwrap()
                .borrow()
                .available()
        );
        for index in 1..=3 {
            let name = format!("{color}Ball{index:02}");
            let target = scene.get_object(&name).unwrap();
            assert!(
                !scene.object_active(&name),
                "hidden spheres must start inactive"
            );
            assert!(super::super::mechanisms::activation_target(&target));
            assert!(scene.activate_object(&name, true).is_some());
            assert!(target.visible() && target.enabled());
            assert!(scene.activate_object(&name, false).is_some());
            assert!(!target.visible() && !target.enabled());
        }
        let position = source.world_transform().position();
        scene
            .get_player(0)
            .transform()
            .borrow_mut()
            .set_position(&position);
        scene
            .get_player(0)
            .update_world_transform(&Transform::new());
        assert!(scene.test_interaction(input(false), 0).is_none());
        assert!(matches!(
            scene.test_interaction(input(true), 0),
            Some(super::super::scene::SceneInteraction::ItemActivation(_))
        ));
        source.set_visible(false);
        assert!(scene.test_interaction(input(true), 0).is_none());
        source.set_visible(true);
        source.set_enabled(false);
        assert!(scene.test_interaction(input(true), 0).is_none());
        source.set_enabled(true);
        scene
            .get_player(0)
            .transform()
            .borrow_mut()
            .set_position(&Vec3::add(&position, &Vec3::new(1000., 0., 0.)));
        scene
            .get_player(0)
            .update_world_transform(&Transform::new());
        assert!(scene.test_interaction(input(true), 0).is_none());
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_m14_transport_buttons_use_real_meshes_and_physical_interaction_gates() {
    use crate::loaders::dff::{DffLoaderConfig, create_entity_from_dff_model};
    use common::store_ext::StoreExt2;
    use fileformats::{
        binrw::BinRead,
        pal4::{cam::CameraDataFile, gob::GobFile},
    };
    use radiance::input::{Axis, AxisState, InputEngine, Key, KeyState, SyntheticInputBridge};
    use std::cell::RefCell;
    struct Input;
    impl InputEngine for Input {
        fn get_key_state(&self, _: Key) -> KeyState {
            KeyState::default()
        }
        fn get_axis_state(&self, _: Axis) -> AxisState {
            AxisState::default()
        }
    }
    let input = |pressed| {
        let bridge = SyntheticInputBridge::new(Rc::new(RefCell::new(Input)));
        if pressed {
            bridge.tap(Key::F);
        }
        Rc::new(RefCell::new(bridge)) as Rc<RefCell<dyn InputEngine>>
    };
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let gob = GobFile::read(&mut std::io::Cursor::new(
        vfs.read_to_end("/gamedata/scenedata/M14/3/GameObjs.gob")
            .unwrap(),
    ))
    .unwrap();
    let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory(false));
    let mut config = DffLoaderConfig::new(&crate::loaders::Pal4TextureResolver);
    config.ignore_root_frame_translation = true;
    for name in ["ctrl_trans02", "ctrl_trans08"] {
        let entry = gob
            .entries
            .iter()
            .find(|entry| entry.name.to_string().unwrap() == name)
            .unwrap();
        let path = format!(
            "/{}{}.dff",
            entry.folder.to_string().unwrap(),
            entry.file_name.to_string().unwrap()
        )
        .replace('\\', "/");
        let entity =
            create_entity_from_dff_model(&factory, &vfs, path, name.into(), true, &config).unwrap();
        entity
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::BACK, entry.rotation[2].to_radians())
            .rotate_axis_angle_local(&Vec3::UP, entry.rotation[1].to_radians())
            .rotate_axis_angle_local(&Vec3::EAST, entry.rotation[0].to_radians())
            .set_position(&Vec3::from(entry.position));
        entity.update_world_transform(&Transform::new());
        entity.add_tag(super::super::scene::TAG_OBJECT);
        let component = Pal4ObjectComponent::create(
            entry.clone(),
            GobObjectType::FLOAT,
            *entity.transform().borrow().matrix(),
        );
        entity.add_component(
            super::super::comdef::IPal4ObjectComponent::uuid(),
            component.query_interface().unwrap(),
        );
        let component = component.inner::<Pal4ObjectComponent>();
        let program = component.traversal.as_ref().unwrap();
        let mut scene = Pal4Scene::new_empty();
        scene.player_interaction_diameters[0] = 80.;
        scene.scene.add_entity(entity.clone());
        let world = scene.scene.collision_world();
        let world = world.inner::<CollisionWorldComponent>();
        assert!(world.attach_dynamic_collider(&entity));
        let ray = Vec3::new(
            entry.position[0],
            entry.position[1] + 1000.,
            entry.position[2],
        );
        let depth = world.dynamic_floor_hit(&ray).unwrap().1;
        let contact = Vec3::new(ray.x, ray.y - depth + 8., ray.z);
        scene
            .get_player(0)
            .transform()
            .borrow_mut()
            .set_position(&contact);
        scene
            .get_player(0)
            .update_world_transform(&Transform::new());
        assert!(
            scene.test_interaction(input(true), 0).is_none(),
            "unregistered mesh"
        );
        component.platform.set(true);
        program.borrow_mut().render_ready = true;
        assert!(
            scene.test_interaction(input(false), 0).is_none(),
            "no automatic research"
        );
        assert!(matches!(
            scene.test_interaction(input(true), 0),
            Some(super::super::scene::SceneInteraction::Traversal(_))
        ));
        for offset in [Vec3::new(61., 0., 0.), Vec3::new(0., 1000., 0.)] {
            scene
                .get_player(0)
                .transform()
                .borrow_mut()
                .set_position(&Vec3::add(&contact, &offset));
            scene
                .get_player(0)
                .update_world_transform(&Transform::new());
            assert!(
                scene.test_interaction(input(true), 0).is_none(),
                "range/height guard"
            );
        }
        let camera = CameraDataFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end(&format!(
                "/gamedata/scenedata/M14/3/{}.cam",
                program.borrow().camera_name
            ))
            .unwrap(),
        ))
        .unwrap();
        let record = &camera.entries()[0];
        program
            .borrow_mut()
            .bind_camera((record.orbit_target().unwrap(), record.duration()));
        assert!(program.borrow_mut().start());
        assert!(
            scene.test_interaction(input(true), 0).is_none(),
            "running group"
        );
        for _ in 0..15 {
            let events = program.borrow_mut().advance(&entity, 0.25, false);
            if events.iter().any(|event| {
                matches!(
                    event,
                    super::super::traversal_controller::TraversalEvent::Camera
                )
            }) {
                break;
            }
        }
        entity.update_world_transform(&Transform::new());
        let expected = if name == "ctrl_trans02" { -4. } else { 0. };
        assert!((depth - world.dynamic_floor_hit(&ray).unwrap().1 - expected).abs() < 0.001);
        assert!(program.borrow().input.get());
        scene.enable_object(name, false).unwrap();
        assert!(!program.borrow().input.get());
        assert!(!program.borrow().running());
        assert!(world.dynamic_floor_hit(&ray).is_none());
        scene.enable_object(name, true).unwrap();
        assert!(scene.reset_object(name));
        assert!(
            !program.borrow().available(),
            "reset/reactivation must not refund research"
        );
    }
}

#[test]
fn platform_carries_only_the_boarded_leader_and_transports_yaw_with_translation() {
    use crate::openpal4::{
        game_context::Pal4GameContext,
        session::{MinimapUpdate, Pal4Session},
    };
    use radiance::{
        comdef::IStaticMeshComponent, components::mesh::static_mesh::StaticMeshComponent,
    };

    let mut scene = Pal4Scene::new_empty();
    let session = Rc::new(RefCell::new(Pal4Session::new()));
    let context = Pal4GameContext::create(scene.scene.clone());
    scene.game_context = Some(context.clone());
    let game = context.inner::<Pal4GameContext>();
    game.set_session(Rc::downgrade(&session));
    game.set_player_diameters([40.; 4]);
    game.floor_surface
        .borrow_mut()
        .refresh(Some([u32::from_le_bytes([255, 204, 153, 51]); 3]));
    let floor = radiance::debug::create_box_entity(Rc::new(UnrenderedFactory(false)));
    floor
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(10., 5., 18.));
    let mesh = floor
        .get_component(IStaticMeshComponent::uuid())
        .unwrap()
        .query_interface::<IStaticMeshComponent>()
        .unwrap();
    let mesh = mesh.inner::<StaticMeshComponent>();
    let vertices = mesh.get_geometries()[0].vertices.to_position_vec().len();
    mesh.set_collision_prelight(&vec![u32::from_le_bytes([153, 51, 0, 102]); vertices]);
    scene
        .scene
        .collision_world()
        .inner::<CollisionWorldComponent>()
        .attach_static_floor(&floor);
    let platform = CoreEntity::create("platform".into(), true);
    scene
        .get_player(0)
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(2., 3., 0.));
    *scene.platform_rider.borrow_mut() = Some(PlatformRide {
        platform: platform.clone(),
        leader: 0,
        position: Vec3::new(0., 0., 0.),
        yaw: 0.,
        rider_position: Vec3::new(2., 3., 0.),
    });
    platform
        .transform()
        .borrow_mut()
        .rotate_axis_angle_local(&Vec3::UP, std::f32::consts::FRAC_PI_2);
    scene.carry_platform_rider();
    let position = scene.get_player(0).transform().borrow().position();
    assert_eq!([position.x, position.y, position.z], [2., 3., 0.]);
    assert!(session.borrow().take_minimap_updates().is_empty());
    platform
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(10., 5., 20.));
    scene.carry_platform_rider();
    let position = scene.get_player(0).transform().borrow().position();
    assert!((position.x - 10.).abs() < 0.0001);
    assert_eq!(position.y, 8.);
    assert!((position.z - 18.).abs() < 0.0001);
    assert_eq!(
        session.borrow().take_minimap_updates(),
        [MinimapUpdate::MechanismPosition {
            x: position.x,
            z: position.z,
            exploring: true,
        }],
    );
    assert_eq!(game.floor_surface.borrow().sound(), Some("WF011"));
    assert_eq!(game.floor_surface.borrow().arena_alpha(), 51);
    assert_eq!(game.movement_ground(0, position), Some(8.));
    assert_eq!(game.floor_surface.borrow().sound(), Some("WF013"));
    assert_eq!(game.floor_surface.borrow().arena_alpha(), 102);
    for player in (1..4).map(|slot| scene.get_player(slot)) {
        assert_eq!(
            player.transform().borrow().matrix().floats(),
            Transform::new().matrix().floats()
        );
    }
    scene.clear_platform_rider_for(&platform);
    assert!(scene.platform_rider.borrow().is_none());
    scene.carry_platform_rider();
    let unchanged = scene.get_player(0).transform().borrow().position();
    assert_eq!(
        [position.x, position.y, position.z],
        [unchanged.x, unchanged.y, unchanged.z]
    );
}

#[test]
fn floating_carry_keeps_native_heading_when_the_composed_yaw_cancels() {
    for (heading, delta, facing, x, z) in [
        (90_f32, -90_f32, 180_f32, 9., 22.),
        (90., -89.999, 0.001, 9.000035, 22.000017),
        (90., -90.001, -0.001, 8.999966, 21.999983),
        (30., -30., 60., 11.232051, 21.866026),
        (270., 90., 180., 11., 18.),
    ] {
        let scene = Pal4Scene::new_empty();
        let platform = CoreEntity::create("platform".into(), true);
        let player = scene.get_player(0).transform();
        player
            .borrow_mut()
            .rotate_axis_angle(&Vec3::UP, heading.to_radians())
            .set_position(&Vec3::new(2., 3., 1.));
        *scene.platform_rider.borrow_mut() = Some(PlatformRide {
            platform: platform.clone(),
            leader: 0,
            position: Vec3::new(0., 0., 0.),
            yaw: 0.,
            rider_position: player.borrow().position(),
        });
        platform
            .transform()
            .borrow_mut()
            .rotate_axis_angle(&Vec3::UP, delta.to_radians())
            .set_position(&Vec3::new(10., 5., 20.));
        scene.carry_platform_rider();

        let pose = player.borrow();
        let (sin, cos) = facing.to_radians().sin_cos();
        assert!((pose.matrix()[0][2] - sin).abs() < 1e-6);
        assert!((pose.matrix()[2][2] - cos).abs() < 1e-6);
        let position = pose.position();
        assert!((position.x - x).abs() < 2e-6);
        assert_eq!(position.y, 8.);
        assert!((position.z - z).abs() < 2e-6);
    }
}

#[test]
fn fixed_pitch_and_roll_do_not_tilt_or_rotate_a_translated_rider() {
    for (pitch, roll) in [(35_f32, 33_f32), (180., 180.)] {
        let scene = Pal4Scene::new_empty();
        let platform = CoreEntity::create("tilted".into(), true);
        platform
            .transform()
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::BACK, roll.to_radians())
            .rotate_axis_angle_local(&Vec3::UP, 273_f32.to_radians())
            .rotate_axis_angle_local(&Vec3::EAST, pitch.to_radians())
            .set_position(&Vec3::new(100., 200., 300.));
        let player = scene.get_player(0).transform();
        player
            .borrow_mut()
            .rotate_axis_angle_local(&Vec3::UP, 0.4)
            .set_position(&Vec3::new(140., 208., 260.));
        let mut expected = *player.borrow().matrix();
        *scene.platform_rider.borrow_mut() = Some(PlatformRide {
            platform: platform.clone(),
            leader: 0,
            position: platform.transform().borrow().position(),
            yaw: yaw(&platform),
            rider_position: player.borrow().position(),
        });
        platform
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(125., 180., 310.));
        scene.carry_platform_rider();
        expected[0][3] += 25.;
        expected[1][3] -= 20.;
        expected[2][3] += 10.;
        assert_eq!(player.borrow().matrix().floats(), expected.floats());
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_q04_clip_registers_bind_pose_skins_but_keeps_floating_and_mixed_meshes_gated() {
    use crate::loaders::dff::{DffLoaderConfig, create_entity_from_dff_model};
    use radiance::{comdef::IStaticMeshComponent, components::mesh::StaticMeshComponent};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let config = DffLoaderConfig::new(&crate::loaders::Pal4TextureResolver);
    for supported in [false, true] {
        let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory(supported));
        for block in ["Q04H", "Q04HY"] {
            let path = format!("/gamedata/PALWorld/Q04/{block}/G.dff");
            let entity =
                create_entity_from_dff_model(&factory, &vfs, &path, "MO001".into(), true, &config)
                    .unwrap();
            assert!(!enable_camera_clip(&entity));
            assert_eq!(enable_motion_camera_clip(&entity), supported);
            let mixed =
                create_entity_from_dff_model(&factory, &vfs, &path, "mixed".into(), true, &config)
                    .unwrap();
            let extra = CoreEntity::create("rigid child".into(), true);
            let mesh = StaticMeshComponent::new(extra.clone(), Vec::new(), factory.clone());
            mesh.set_model_sphere(radiance::math::BoundingSphere {
                center: [0., 0., 0.],
                radius: 0.,
            });
            extra.add_component(IStaticMeshComponent::uuid(), ComRc::from_object(mesh));
            mixed.attach(extra);
            assert!(!enable_motion_camera_clip(&mixed));
        }
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_rendered_platform_reactivation_filters_collision_and_clears_the_rider() {
    use crate::loaders::dff::{DffLoaderConfig, create_entity_from_dff_model};
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory(false));
    let mut config = DffLoaderConfig::new(&crate::loaders::Pal4TextureResolver);
    config.ignore_root_frame_translation = true;
    for (map, block, name) in [("M14", "3", "trans02"), ("M15", "2", "JPuzzleI_3")] {
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end(&format!("/gamedata/scenedata/{map}/{block}/GameObjs.gob"))
                .unwrap(),
        ))
        .unwrap();
        let entry = gob
            .entries
            .iter()
            .find(|e| e.name.to_string().unwrap() == name)
            .unwrap();
        let path = format!(
            "/{}{}.dff",
            entry.folder.to_string().unwrap(),
            entry.file_name.to_string().unwrap()
        )
        .replace('\\', "/");
        let entity =
            create_entity_from_dff_model(&factory, &vfs, path, name.into(), true, &config).unwrap();
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::from(entry.position));
        let component = Pal4ObjectComponent::create(
            entry.clone(),
            GobObjectType::FLOAT,
            *entity.transform().borrow().matrix(),
        );
        component.inner::<Pal4ObjectComponent>().platform.set(true);
        entity.add_component(
            crate::openpal4::comdef::IPal4ObjectComponent::uuid(),
            component.query_interface().unwrap(),
        );
        entity.add_tag(super::super::scene::TAG_OBJECT);
        let scene = Pal4Scene::new_empty();
        scene.scene.add_entity(entity.clone());
        let world = scene.scene.collision_world();
        let world = world.inner::<CollisionWorldComponent>();
        assert!(world.attach_dynamic_collider(&entity), "{name} mesh");
        let origin = [-40., 0., 40.]
            .into_iter()
            .find_map(|x| {
                [-40., 0., 40.].into_iter().find_map(|z| {
                    let origin = Vec3::new(
                        entry.position[0] + x,
                        entry.position[1] + 1000.,
                        entry.position[2] + z,
                    );
                    world.dynamic_floor_hit(&origin).map(|_| origin)
                })
            })
            .unwrap();
        let (_, depth) = world.dynamic_floor_hit(&origin).unwrap();
        scene
            .get_player(0)
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(origin.x, origin.y - depth + 8., origin.z));
        scene.prepare_platform_rider(0);
        assert!(scene.platform_rider.borrow().is_some(), "{name} boarding");
        let pose = *entity.transform().borrow().matrix();
        for _ in 0..3 {
            if name == "trans02" {
                scene.activate_object(name, false).unwrap();
            } else {
                assert!(scene.activate_object(name, false).is_none());
                scene.enable_object(name, false).unwrap();
            }
            assert!(scene.platform_rider.borrow().is_none());
            assert!(world.dynamic_floor_hit(&origin).is_none());
            assert!(
                world
                    .floor_ray_caster()
                    .cast_aa_ny(origin.x, origin.y, origin.z)
                    .is_none()
            );
            if name == "trans02" {
                scene.activate_object(name, true).unwrap();
            } else {
                scene.enable_object(name, true).unwrap();
            }
            assert!(scene.platform_rider.borrow().is_none());
            assert!(world.attach_dynamic_collider(&entity));
            assert_eq!(world.dynamic_floor_hit(&origin).unwrap().1, depth);
            assert_eq!(entity.transform().borrow().matrix().floats(), pose.floats());
            scene.prepare_platform_rider(0);
            assert!(scene.platform_rider.borrow().is_some());
        }
    }
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_fixed_surfaces_use_full_mesh_pose_without_tasks_or_disappearance() {
    use crate::loaders::dff::{DffLoaderConfig, create_entity_from_dff_model};
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let factory: Rc<dyn ComponentFactory> = Rc::new(UnrenderedFactory(false));
    let mut config = DffLoaderConfig::new(&crate::loaders::Pal4TextureResolver);
    config.ignore_root_frame_translation = true;
    let mut accepted = Vec::new();
    let mut stored_count = 0;
    for block in ["1", "2"] {
        let gob = GobFile::read(&mut std::io::Cursor::new(
            vfs.read_to_end(&format!("/gamedata/scenedata/M15/{block}/GameObjs.gob"))
                .unwrap(),
        ))
        .unwrap();
        for (index, entry) in gob.entries.iter().enumerate() {
            if gob.header.object_types[index] != GobObjectType::FLOAT
                || entry
                    .parameters
                    .iter()
                    .any(|p| p.name().starts_with(Machine::TASK_LIST_PREFIX))
            {
                continue;
            }
            let stored = entry
                .get_property(Fixed::STORE)
                .and_then(GobProperty::value_i32)
                .unwrap_or(0)
                != 0;
            assert!(supported_platform(entry, GobObjectType::FLOAT, false));
            let name = entry.name.to_string().unwrap();
            accepted.push(format!("{block}/{name}"));
            assert!(
                super::super::mechanisms::ObjectMotion::from_entry(entry, GobObjectType::FLOAT)
                    .is_none()
            );
            assert!(ScriptPlatform::from_entry(entry, GobObjectType::FLOAT).is_none());
            let path = format!(
                "/{}{}.dff",
                entry.folder.to_string().unwrap(),
                entry.file_name.to_string().unwrap()
            )
            .replace('\\', "/");
            let entity =
                create_entity_from_dff_model(&factory, &vfs, path, name.clone(), true, &config)
                    .unwrap();
            let scale = entry
                .get_property(Fixed::SCALE)
                .and_then(GobProperty::value_f32)
                .unwrap_or(1.);
            entity
                .transform()
                .borrow_mut()
                .scale_local(&Vec3::new(scale, scale, scale))
                .rotate_axis_angle_local(&Vec3::BACK, entry.rotation[2].to_radians())
                .rotate_axis_angle_local(&Vec3::UP, entry.rotation[1].to_radians())
                .rotate_axis_angle_local(&Vec3::EAST, entry.rotation[0].to_radians())
                .set_position(&Vec3::from(entry.position));
            let initial = *entity.transform().borrow().matrix();
            let component =
                Pal4ObjectComponent::create(entry.clone(), GobObjectType::FLOAT, initial);
            component.inner::<Pal4ObjectComponent>().platform.set(true);
            entity.add_component(
                crate::openpal4::comdef::IPal4ObjectComponent::uuid(),
                component
                    .query_interface::<radiance::comdef::IComponent>()
                    .unwrap(),
            );
            let scene = Pal4Scene::new_empty();
            let world = scene.scene.collision_world();
            let world = world.inner::<CollisionWorldComponent>();
            assert!(world.attach_dynamic_collider(&entity), "{name} mesh");
            let point = [-40., 0., 40.]
                .into_iter()
                .find_map(|x| {
                    [-40., 0., 40.].into_iter().find_map(|z| {
                        let origin = Vec3::new(
                            entry.position[0] + x,
                            entry.position[1] + 1000.,
                            entry.position[2] + z,
                        );
                        world
                            .dynamic_floor_hit(&origin)
                            .map(|(_, depth)| Vec3::new(origin.x, origin.y - depth + 8., origin.z))
                    })
                })
                .unwrap_or_else(|| panic!("{name} has no contact near its pivot"));
            scene
                .get_player(0)
                .transform()
                .borrow_mut()
                .set_position(&point);
            scene.prepare_platform_rider(0);
            assert_eq!(
                scene
                    .platform_rider
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .platform
                    .ptr_value(),
                entity.ptr_value(),
                "{name} boarding"
            );
            entity.transform().borrow_mut().set_position(&Vec3::new(
                entry.position[0] + 10.,
                entry.position[1] + 2.,
                entry.position[2] + 3.,
            ));
            scene.carry_platform_rider();
            let carried = scene.get_player(0).transform().borrow().position();
            assert!(
                (carried.x - point.x - 10.).abs() < 0.001
                    && (carried.y - point.y - 2.).abs() < 0.001
                    && (carried.z - point.z - 3.).abs() < 0.001,
                "{name} transport"
            );
            for row in 0..3 {
                for col in 0..3 {
                    assert_eq!(
                        entity.transform().borrow().matrix()[row][col],
                        initial[row][col]
                    );
                }
            }
            scene.prepare_platform_rider(0);
            assert!(
                scene.platform_rider.borrow().is_some(),
                "{name} repeat contact"
            );
            entity.set_visible(false);
            scene.prepare_platform_rider(0);
            assert!(scene.platform_rider.borrow().is_none(), "{name} hide");
            entity.set_visible(true);
            entity.set_enabled(false);
            scene.prepare_platform_rider(0);
            assert!(scene.platform_rider.borrow().is_none(), "{name} disable");
            entity.set_enabled(true);
            scene.prepare_platform_rider(0);
            assert!(scene.platform_rider.borrow().is_some(), "{name} re-enable");
            if stored {
                use super::super::states::persistent_state::{PAL4_APP_NAME, Pal4PersistentState};
                stored_count += 1;
                let current = *entity.transform().borrow().matrix();
                for (active, visible) in
                    [(false, false), (false, true), (true, false), (true, true)]
                {
                    component.inner::<Pal4ObjectComponent>().active.set(true);
                    entity.set_visible(true);
                    entity.set_enabled(true);
                    scene.prepare_platform_rider(0);
                    assert!(
                        scene.platform_rider.borrow().is_some(),
                        "{name} prior rider"
                    );
                    component.inner::<Pal4ObjectComponent>().active.set(active);
                    entity.set_visible(visible);
                    entity.set_enabled(active);
                    entity
                        .transform()
                        .borrow_mut()
                        .scale_local(&Vec3::new(2., 2., 2.));
                    let saved = FixedPlatformProgress::snapshot(&entity).unwrap();
                    let mut state = Pal4PersistentState::new(PAL4_APP_NAME.into());
                    let key = format!("m15\\{block}\\{name}").to_lowercase();
                    state.set_fixed_platform(key.clone(), saved);
                    let restored: Pal4PersistentState =
                        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
                    entity
                        .transform()
                        .borrow_mut()
                        .set_matrix(radiance::math::Mat44::new_identity());
                    entity.set_visible(!visible);
                    entity.set_enabled(!active);
                    component.inner::<Pal4ObjectComponent>().active.set(!active);
                    assert!(
                        restored
                            .fixed_platform(&key)
                            .unwrap()
                            .restore(&entity, &scene)
                    );
                    assert!(
                        scene.platform_rider.borrow().is_none(),
                        "{name} stale rider"
                    );
                    assert_eq!(entity.visible(), visible);
                    assert_eq!(entity.enabled(), active);
                    assert_eq!(
                        component.inner::<Pal4ObjectComponent>().active.get(),
                        active
                    );
                    for row in 0..4 {
                        for col in 0..4 {
                            assert!(
                                (entity.transform().borrow().matrix()[row][col]
                                    - current[row][col])
                                    .abs()
                                    < 0.001,
                                "{name} restored pose"
                            );
                        }
                    }
                    scene.prepare_platform_rider(0);
                    assert_eq!(
                        scene.platform_rider.borrow().is_some(),
                        active && visible,
                        "{name} restored contact"
                    );
                    let origin = Vec3::new(carried.x, carried.y + 1000., carried.z);
                    assert_eq!(
                        world.dynamic_floor_hit(&origin).is_some(),
                        active,
                        "{name} native activation controls mesh registration"
                    );
                    assert_eq!(
                        world
                            .floor_ray_caster()
                            .cast_aa_ny(origin.x, origin.y, origin.z)
                            .is_some(),
                        active,
                        "{name} general floor participation"
                    );
                }
                let mut malformed = FixedPlatformProgress::snapshot(&entity).unwrap();
                malformed.active = false;
                malformed.visible = false;
                malformed.rotation.x = f32::NAN;
                assert!(!malformed.restore(&entity, &scene));
                assert_eq!(entity.visible(), true);
                assert!(entity.enabled());
                assert!(component.inner::<Pal4ObjectComponent>().active.get());
                assert!(
                    scene.platform_rider.borrow().is_some(),
                    "{name} invalid restore lost rider"
                );
                malformed = FixedPlatformProgress::snapshot(&entity).unwrap();
                malformed.active = false;
                malformed.visible = false;
                malformed.position.y = f32::INFINITY;
                assert!(!malformed.restore(&entity, &scene));
                assert!(entity.visible());
                assert!(entity.enabled());
                assert!(component.inner::<Pal4ObjectComponent>().active.get());
                assert!(
                    scene.platform_rider.borrow().is_some(),
                    "{name} invalid restore lost rider"
                );
                for row in 0..4 {
                    for col in 0..4 {
                        assert!(
                            (entity.transform().borrow().matrix()[row][col] - current[row][col])
                                .abs()
                                < 0.001,
                            "{name} invalid restore mutated pose"
                        );
                    }
                }
                let saved = FixedPlatformProgress::snapshot(&entity).unwrap();
                component.inner::<Pal4ObjectComponent>().platform.set(false);
                assert!(FixedPlatformProgress::snapshot(&entity).is_none());
                assert!(!saved.restore(&entity, &scene));
            } else {
                assert!(
                    FixedPlatformProgress::snapshot(&entity).is_none(),
                    "{name} nonstored snapshot"
                );
            }
            let mut malformed = entry.clone();
            malformed.rotation[0] = f32::NAN;
            assert!(!supported_platform(&malformed, GobObjectType::FLOAT, false));
        }
    }
    assert_eq!(accepted.len(), 51, "{accepted:?}");
    assert_eq!(stored_count, 22);
    assert!(accepted.contains(&"1/JPuzzleC01".into()));
    assert!(accepted.contains(&"2/JPuzzleI_3".into()));
    assert!(accepted.contains(&"2/trans10".into()));
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn support_prefers_static_floor_then_selects_an_eligible_higher_deck() {
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let gob = GobFile::read(&mut std::io::Cursor::new(
        vfs.read_to_end("/gamedata/scenedata/M15/1/GameObjs.gob")
            .unwrap(),
    ))
    .unwrap();
    let entry = gob
        .entries
        .iter()
        .find(|e| e.name.to_string().unwrap() == "trans12")
        .unwrap();
    let scene = Pal4Scene::new_empty();
    let platform = radiance::debug::create_box_entity(Rc::new(UnrenderedFactory(false)));
    let component = Pal4ObjectComponent::create(
        entry.clone(),
        GobObjectType::FLOAT,
        *platform.transform().borrow().matrix(),
    );
    component.inner::<Pal4ObjectComponent>().platform.set(true);
    platform.add_component(
        crate::openpal4::comdef::IPal4ObjectComponent::uuid(),
        component
            .query_interface::<radiance::comdef::IComponent>()
            .unwrap(),
    );
    let world = scene.scene.collision_world();
    let world = world.inner::<CollisionWorldComponent>();
    assert!(world.attach_dynamic_collider(&platform));
    let origin = Vec3::new(0., 10000., 0.);
    let (_, depth) = world.dynamic_floor_hit(&origin).unwrap();
    let static_floor = radiance::debug::create_box_entity(Rc::new(UnrenderedFactory(false)));
    static_floor
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(0., 4., 0.));
    world.attach_static_floor(&static_floor);
    assert!(world.cast_aa_ny(&origin).unwrap() < depth);
    let context = crate::openpal4::game_context::Pal4GameContext::create(scene.scene.clone());
    let context = context.inner::<crate::openpal4::game_context::Pal4GameContext>();
    context.set_player_diameters([80.; 4]);
    platform
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(0., 7., 0.));
    let candidate = Vec3::new(0., 8., 0.);
    assert_eq!(
        placement_support(world, false, candidate, 3., 5.).map(|point| point.y),
        Some(7.)
    );
    assert_eq!(
        placement_support(world, true, candidate, 3., 5.).map(|point| point.y),
        Some(10.)
    );
    assert!(placement_support(world, true, candidate, 1., 1.25).is_none());
    assert!(placement_support(world, false, candidate, 3., 0.5).is_none());
    assert_eq!(context.movement_ground(0, Vec3::new(0., 0., 0.)), Some(10.));
    let just_below = Vec3::new(0., -2. * f32::EPSILON, 0.);
    assert_eq!(
        ground_hit(world, just_below, 28., 42.4).unwrap().height,
        10.
    );
    assert_eq!(context.movement_ground(0, just_below), None);
    // The highest candidate is the deck, but at eleven units the native
    // static-to-floating handoff rejects it rather than falling back.
    platform
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(0., 15., 0.));
    assert_eq!(context.movement_ground(0, Vec3::new(0., 7., 0.)), None);
    platform
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(0., 14., 0.));
    assert_eq!(context.movement_ground(0, Vec3::new(0., 7., 0.)), Some(17.));
    assert_eq!(
        context
            .leap_preview_ground(Vec3::new(0., 107., 0.))
            .map(|p| p.y),
        Some(7.)
    );
    assert_eq!(
        context
            .leap_preview_ground(Vec3::new(0., 108., 0.))
            .map(|p| p.y),
        Some(17.)
    );
    platform.set_visible(false);
    assert!(
        context
            .leap_preview_ground(Vec3::new(0., 108., 0.))
            .is_none()
    );
    platform.set_visible(true);
    platform
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(0., 0., 0.));
    let upper = radiance::debug::create_box_entity(Rc::new(UnrenderedFactory(false)));
    upper
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(0., 4., 0.));
    let upper_component = Pal4ObjectComponent::create(
        entry.clone(),
        GobObjectType::FLOAT,
        *upper.transform().borrow().matrix(),
    );
    upper.add_component(
        crate::openpal4::comdef::IPal4ObjectComponent::uuid(),
        upper_component
            .query_interface::<radiance::comdef::IComponent>()
            .unwrap(),
    );
    assert!(world.attach_dynamic_collider(&upper));
    scene
        .get_player(0)
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(0., 10000. - depth + 8., 0.));
    scene.prepare_platform_rider(0);
    assert!(scene.platform_rider.borrow().is_none());
    upper_component
        .inner::<Pal4ObjectComponent>()
        .platform
        .set(true);
    upper
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(0., 4., 100.));
    let leap_end = Vec3::new(0., 3., 100.);
    assert!(!context.leap_needs_walls(true, leap_end, 15.));
    assert!(context.leap_needs_walls(false, leap_end, 15.));
    let mut flight_support = Some(platform.clone());
    let landing = context
        .leap_landing(
            0,
            Vec3::new(0., 12., 98.),
            Vec3::new(0., 6., 100.),
            &mut flight_support,
            true,
        )
        .expect("leap lands on the newly selected deck");
    assert_eq!(landing.y, 7.);
    assert_eq!(flight_support.unwrap().ptr_value(), upper.ptr_value());
    upper.set_visible(false);
    assert!(context.leap_needs_walls(true, leap_end, 15.));
    upper.set_visible(true);
    upper
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(0., 4., 0.));
    // At equal heights static support still wins.
    scene.prepare_platform_rider(0);
    assert!(scene.platform_rider.borrow().is_none());

    platform
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(0., 6., 0.));
    upper
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(0., 9., 0.));
    upper_component
        .inner::<Pal4ObjectComponent>()
        .platform
        .set(false);
    scene.prepare_platform_rider(0);
    // A nearer dynamic mesh that is not a registered platform must not veto contact.
    assert_eq!(
        scene
            .platform_rider
            .borrow()
            .as_ref()
            .unwrap()
            .platform
            .ptr_value(),
        platform.ptr_value()
    );
    upper_component
        .inner::<Pal4ObjectComponent>()
        .platform
        .set(true);
    upper.set_visible(false);
    assert_eq!(
        world.dynamic_floor_hit(&origin).unwrap().0.ptr_value(),
        upper.ptr_value()
    );
    scene.prepare_platform_rider(0);
    assert_eq!(
        scene
            .platform_rider
            .borrow()
            .as_ref()
            .unwrap()
            .platform
            .ptr_value(),
        platform.ptr_value()
    );
    upper.set_visible(true);
    scene.prepare_platform_rider(0);
    assert_eq!(
        scene
            .platform_rider
            .borrow()
            .as_ref()
            .unwrap()
            .platform
            .ptr_value(),
        upper.ptr_value()
    );
    upper.set_enabled(false);
    scene.prepare_platform_rider(0);
    assert_eq!(
        scene
            .platform_rider
            .borrow()
            .as_ref()
            .unwrap()
            .platform
            .ptr_value(),
        platform.ptr_value()
    );
    upper.set_enabled(true);
    scene.prepare_platform_rider(0);
    assert_eq!(
        scene
            .platform_rider
            .borrow()
            .as_ref()
            .unwrap()
            .platform
            .ptr_value(),
        upper.ptr_value()
    );
    upper.set_visible(false);
    scene.prepare_platform_rider(0);
    assert_eq!(
        scene
            .platform_rider
            .borrow()
            .as_ref()
            .unwrap()
            .platform
            .ptr_value(),
        platform.ptr_value()
    );
    platform
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(10., 0., 0.));
    scene.carry_platform_rider();
    assert_eq!(scene.get_player(0).transform().borrow().position().x, 10.);
}

#[test]
fn stationary_rider_rejects_a_static_handoff_just_over_ten_units() {
    let scene = Pal4Scene::new_empty();
    let platform = CoreEntity::create("platform".into(), true);
    let floor = radiance::debug::create_box_entity(Rc::new(UnrenderedFactory(false)));
    floor.set_position(0., 7., 0.);
    scene
        .scene
        .collision_world()
        .inner::<CollisionWorldComponent>()
        .attach_static_floor(&floor);

    for (y, retained) in [(-2. * f32::EPSILON, true), (0., false)] {
        let rider_position = Vec3::new(0., y, 0.);
        scene.get_player(0).set_position(0., y, 0.);
        *scene.platform_rider.borrow_mut() = Some(PlatformRide {
            platform: platform.clone(),
            leader: 0,
            position: Vec3::new(0., 0., 0.),
            yaw: 0.,
            rider_position,
        });
        scene.prepare_platform_rider(0);
        assert_eq!(scene.platform_rider.borrow().is_some(), retained);
    }
}

#[test]
fn stationary_rider_survives_a_missed_query_but_a_moved_or_disabled_rider_does_not() {
    let scene = Pal4Scene::new_empty();
    let platform = CoreEntity::create("platform".into(), true);
    let ride = || PlatformRide {
        platform: platform.clone(),
        leader: 0,
        position: Vec3::new(0., 0., 0.),
        yaw: 0.,
        rider_position: Vec3::new(0., 0., 0.),
    };
    *scene.platform_rider.borrow_mut() = Some(ride());
    scene.prepare_platform_rider(0);
    assert!(scene.platform_rider.borrow().is_some());
    platform
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(10., 0., 0.));
    scene.carry_platform_rider();
    scene.prepare_platform_rider(0);
    platform
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(20., 0., 0.));
    scene.carry_platform_rider();
    assert_eq!(scene.get_player(0).transform().borrow().position().x, 20.);
    scene.prepare_platform_rider(1);
    assert!(scene.platform_rider.borrow().is_none());
    *scene.platform_rider.borrow_mut() = Some(ride());
    scene.prepare_platform_rider(0);
    assert!(scene.platform_rider.borrow().is_none());
    scene
        .get_player(0)
        .transform()
        .borrow_mut()
        .set_position(&Vec3::new(0., 0., 0.));
    *scene.platform_rider.borrow_mut() = Some(ride());
    platform.set_enabled(false);
    scene.prepare_platform_rider(0);
    assert!(scene.platform_rider.borrow().is_none());
}

#[test]
fn floating_support_uses_only_class_zero_collision() {
    use super::super::game_context::{MovementEvfKind, Pal4GameContext};

    let scene = Pal4Scene::new_empty();
    let context = Pal4GameContext::create(scene.scene.clone());
    let game = context.inner::<Pal4GameContext>();
    game.set_player_diameters([80.; 4]);
    let world = scene.scene.collision_world();
    let wall = radiance::debug::create_box_entity(Rc::new(UnrenderedFactory(false)));
    world
        .inner::<CollisionWorldComponent>()
        .attach_collider(&wall);
    let attach = |id, kind| {
        game.attach_movement_evf(
            id,
            kind,
            vec![
                Vec3::new(54., -60., -100.),
                Vec3::new(54., 100., -100.),
                Vec3::new(54., 100., 100.),
                Vec3::new(54., -60., 100.),
            ],
            vec![0, 1, 2, 0, 2, 3],
        );
    };
    attach(0, MovementEvfKind::Script("entry".into()));
    let approach = Vec3::new(-24., -30., 0.);
    let crossing = Vec3::new(82., 0., 0.);
    assert_eq!(
        game.resolve_movement_step(0, approach, crossing).norm2(),
        0.
    );
    assert!(game.take_pending_events().is_empty());

    let ride = game.platform_rider();
    *ride.borrow_mut() = Some(PlatformRide {
        platform: CoreEntity::create("support".into(), true),
        leader: 0,
        position: Vec3::new(0., 0., 0.),
        yaw: 0.,
        rider_position: approach,
    });
    assert_eq!(
        game.resolve_movement_step(0, approach, crossing).x,
        crossing.x
    );
    assert!(game.take_pending_events().is_empty());
    attach(1, MovementEvfKind::Barrier);
    assert_eq!(
        game.resolve_movement_step(0, approach, crossing).norm2(),
        0.
    );
    assert!(game.take_pending_events().is_empty());

    ride.borrow_mut().take();
    game.detach_movement_evf(1);
    game.resolve_movement_step(0, Vec3::new(24., -30., 0.), Vec3::new(34., 0., 0.));
    assert_eq!(game.take_pending_events(), ["entry"]);
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_linear_platforms_are_complete_and_other_task_families_stay_gated() {
    use super::super::mechanisms::ObjectMotion;
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let mut accepted = Vec::new();
    for (scene, block) in [("M14", "3"), ("M15", "1"), ("M15", "2"), ("M17", "2")] {
        let bytes = vfs
            .read_to_end(&format!("/gamedata/scenedata/{scene}/{block}/GameObjs.gob"))
            .unwrap();
        let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
        for (index, entry) in gob.entries.iter().enumerate() {
            if gob.header.object_types[index] != GobObjectType::FLOAT {
                continue;
            }
            let motion = ObjectMotion::from_entry(entry, GobObjectType::FLOAT);
            if motion.is_some() {
                assert!(supported_platform(entry, GobObjectType::FLOAT, true));
                accepted.push(format!(
                    "{scene}/{block}/{}",
                    entry.name.to_string().unwrap()
                ));
            } else if ScriptPlatform::from_entry(entry, GobObjectType::FLOAT).is_none()
                && entry
                    .parameters
                    .iter()
                    .any(|p| p.name().starts_with(Machine::TASK_LIST_PREFIX))
            {
                assert!(!supported_platform(entry, GobObjectType::FLOAT, false));
            }
        }
    }
    assert_eq!(
        accepted,
        [
            "M14/3/flat01",
            "M14/3/flat02",
            "M14/3/trans01",
            "M14/3/trans02",
            "M14/3/trans03",
            "M14/3/trans04",
            "M14/3/trans05",
            "M14/3/trans06",
            "M14/3/trans07",
            "M14/3/trans08",
            "M15/1/JPuzzleA01",
            "M15/1/JPuzzleA03",
            "M15/1/JPuzzleA05",
            "M15/1/JPuzzleB04",
            "M15/1/JPuzzleB05",
            "M15/1/JPuzzleB06",
            "M15/1/JPuzzleC03",
            "M15/1/JPuzzleC05",
            "M15/1/JPuzzleD_1",
            "M15/1/JPuzzleD_2",
            "M15/1/JPuzzleD_9",
            "M15/1/JPuzzleE_2",
            "M15/1/JPuzzleE_3",
            "M15/1/JPuzzleE_5",
            "M15/1/JPuzzleE_8",
            "M15/1/trans01",
            "M15/1/trans02",
            "M15/1/trans03",
            "M15/1/trans04",
            "M15/1/trans05",
            "M15/1/trans06",
            "M15/1/trans07",
            "M15/1/trans09",
            "M15/1/trans10",
            "M15/1/trans11",
            "M15/1/trans12",
            "M15/2/JPuzzleF_1",
            "M15/2/JPuzzleF_2",
            "M15/2/JPuzzleF_5",
            "M15/2/JPuzzleF_6",
            "M15/2/JPuzzleG_2",
            "M15/2/JPuzzleG_4",
            "M15/2/JPuzzleG_7",
            "M15/2/JPuzzleG_8",
            "M15/2/JPuzzleH_1",
            "M15/2/JPuzzleH_11",
            "M15/2/JPuzzleH_3",
            "M15/2/JPuzzleH_8",
            "M15/2/JPuzzleI_13",
            "M15/2/JPuzzleI_14",
            "M15/2/JPuzzleI_4",
            "M15/2/JPuzzleI_9",
            "M15/2/trans01",
            "M15/2/trans02",
            "M15/2/trans03",
            "M15/2/trans04",
            "M15/2/trans05",
            "M15/2/trans06",
            "M15/2/trans07",
            "M15/2/trans11",
            "M15/2/trans12",
            "M15/2/trans13",
            "M15/2/trans14",
            "M15/2/trans15",
            "M15/2/trans16",
            "M15/2/trans17",
            "M15/2/trans18",
            "M15/2/trans19",
            "M15/2/trans20",
            "M15/2/trans21",
            "M15/2/trans34",
            "M17/2/trans01",
            "M17/2/trans02",
        ]
    );
    let bytes = vfs
        .read_to_end("/gamedata/scenedata/M08/2/GameObjs.gob")
        .unwrap();
    let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
    for (name, supported) in [("floor02", true), ("floor01", true)] {
        let index = gob
            .entries
            .iter()
            .position(|e| e.name.to_string().unwrap() == name)
            .unwrap();
        assert_eq!(
            supported_platform(&gob.entries[index], gob.header.object_types[index], false),
            supported
        );
    }
}

#[test]
fn boarding_program_waits_strictly_deduplicates_board_edges_and_settles() {
    let mut program = ScriptPlatform {
        function: "board".into(),
        delay: 0.2,
        remaining: 2,
        phase: ScriptPlatformPhase::Idle,
    };
    program.board();
    program.board();
    assert_eq!(program.remaining, 1);
    assert!(program.advance(0.2).is_none());
    assert_eq!(program.advance(0.1).as_deref(), Some("board"));
    program.board();
    assert_eq!(program.remaining, 1);
    assert!(matches!(program.phase, ScriptPlatformPhase::Running));
    program.advance(0.1);
    assert!(matches!(program.phase, ScriptPlatformPhase::Settling));
    program.advance(0.1);
    program.board();
    assert_eq!(program.remaining, 0);
    program.reset();
    program.board();
    assert!(matches!(program.phase, ScriptPlatformPhase::Idle));

    program.remaining = -1;
    program.board();
    assert_eq!(program.advance(0.3).as_deref(), Some("board"));
    program.advance(0.1);
    program.advance(0.1);
    assert!(matches!(program.phase, ScriptPlatformPhase::Idle));
    program.board();
    assert!(matches!(program.phase, ScriptPlatformPhase::Waiting(_)));
    program.reset();
    assert!(program.advance(1.).is_none());
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_boarding_platforms_have_complete_programs_and_script_entries() {
    use crate::scripting::angelscript::ScriptModule;
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let mut accepted = 0;
    let mut start_relative = 0;
    for (scene, blocks) in [("M08", vec!["2", "3", "4"]), ("M15", vec!["2"])] {
        let script = ScriptModule::read_from_buffer(
            &vfs.read_to_end(&format!("/gamedata/script/{scene}.csb"))
                .unwrap(),
        )
        .unwrap();
        for block in blocks {
            let bytes = vfs
                .read_to_end(&format!("/gamedata/scenedata/{scene}/{block}/GameObjs.gob"))
                .unwrap();
            let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
            for (index, entry) in gob.entries.iter().enumerate() {
                if let Some(program) =
                    ScriptPlatform::from_entry(entry, gob.header.object_types[index])
                {
                    assert!(supported_platform(entry, GobObjectType::FLOAT, false));
                    assert!(script.functions.iter().any(|f| f.name == program.function));
                    accepted += 1;
                    for property in &entry.parameters {
                        if let GobProperty::GobPropertyObjectArray(array) = property {
                            if property.name().starts_with(Machine::TASK_LIST_PREFIX) {
                                start_relative += usize::from(
                                    array.0[0]
                                        .get_property(Task::WAIT_MODE)
                                        .and_then(GobProperty::value_i32)
                                        == Some(2),
                                );
                            }
                        }
                    }
                }
            }
        }
        let context = super::super::scripting::create_context();
        for name in if scene == "M08" {
            vec!["func7004"]
        } else {
            vec!["func7022"]
        } {
            let function = script.functions.iter().find(|f| f.name == name).unwrap();
            let calls: Vec<_> = function
                .inst2
                .iter()
                .filter(|i| i.inst == 97)
                .map(|i| {
                    let operand = i32::from_le_bytes(i.params[..4].try_into().unwrap());
                    context.functions()[(-operand - 1) as usize].name.as_str()
                })
                .collect();
            if scene == "M08" {
                assert!(calls.contains(&"giScriptClearCTXButCurrent"));
                assert!(calls.contains(&"giPlayerCurrentSetPos"));
                assert!(calls.contains(&"giFlashOutWhite"));
            } else {
                for call in function.inst2.iter().filter(|i| i.inst == 12) {
                    let index = u32::from_le_bytes(call.params[..4].try_into().unwrap()) as usize;
                    let helper = &script.functions[index];
                    assert_eq!(helper.param_types.len(), 10);
                    assert_eq!(helper.inst2.last().unwrap().params, 10u16.to_le_bytes());
                    let helper_calls: Vec<_> = helper
                        .inst2
                        .iter()
                        .filter(|i| i.inst == 97)
                        .map(|i| {
                            let operand = i32::from_le_bytes(i.params[..4].try_into().unwrap());
                            context.functions()[(-operand - 1) as usize].name.as_str()
                        })
                        .collect();
                    assert_eq!(helper.name, "func7021");
                    assert!(helper_calls.contains(&"giGetVisibleObject"));
                    assert!(helper_calls.contains(&"giSetObjectVisible"));
                }
            }
        }
    }
    assert_eq!((accepted, start_relative), (127, 3));
    let bytes = vfs
        .read_to_end("/gamedata/scenedata/M14/3/GameObjs.gob")
        .unwrap();
    let gob = GobFile::read(&mut std::io::Cursor::new(bytes)).unwrap();
    let entry = gob
        .entries
        .iter()
        .find(|e| e.name.to_string().unwrap() == "ctrl_flat01")
        .unwrap();
    assert!(ScriptPlatform::from_entry(entry, GobObjectType::FLOAT).is_none());
    assert!(!supported_platform(entry, GobObjectType::FLOAT, false));
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_moving_examine_platform_requires_its_independent_scene_callback() {
    use crate::scripting::angelscript::ScriptModule;
    use common::store_ext::StoreExt2;
    use fileformats::{binrw::BinRead, pal4::gob::GobFile};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let gob = GobFile::read(&mut std::io::Cursor::new(
        vfs.read_to_end("/gamedata/scenedata/M15/2/GameObjs.gob")
            .unwrap(),
    ))
    .unwrap();
    let entry = gob
        .entries
        .iter()
        .find(|entry| entry.name.to_string().unwrap() == "trans19")
        .unwrap();
    let mut module =
        ScriptModule::read_from_buffer(&vfs.read_to_end("/gamedata/script/M15.csb").unwrap())
            .unwrap();
    assert!(supported_platform(entry, GobObjectType::FLOAT, true));
    assert!(!supported_platform(entry, GobObjectType::FLOAT, false));
    assert!(ScriptPlatform::from_entry(entry, GobObjectType::FLOAT).is_none());
    assert!(examine_available(entry, &module));
    let native = super::super::scripting::create_context();
    let function = module
        .functions
        .iter()
        .find(|f| f.name == "func7007")
        .unwrap();
    let calls: Vec<_> = function
        .inst2
        .iter()
        .filter(|i| i.inst == 97)
        .map(|i| {
            let operand = i32::from_le_bytes(i.params[..4].try_into().unwrap());
            native.functions()[(-operand - 1) as usize].name.as_str()
        })
        .collect();
    assert!(calls.contains(&"giGOMTouch"));
    assert!(calls.contains(&"giStartJigsawGame"));
    assert!(!calls.contains(&"giGOBReset"));
    assert!(!calls.contains(&"giGOBMovment"));
    module.functions.retain(|f| f.name != "func7007");
    assert!(!examine_available(entry, &module));
}

#[test]
#[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
fn original_visibility_puzzle_callbacks_execute_their_helper_with_ten_arguments() {
    use crate::scripting::angelscript::{
        GlobalFunctionState, ScriptGlobalContext, ScriptGlobalFunction, ScriptModule,
    };
    use common::store_ext::StoreExt2;
    use std::{cell::RefCell, collections::HashMap, rc::Rc};
    let vfs = packfs::init_virtual_fs(&std::env::var("PAL4_ASSET_ROOT").unwrap(), None);
    let module = Rc::new(RefCell::new(
        ScriptModule::read_from_buffer(&vfs.read_to_end("/gamedata/script/M15.csb").unwrap())
            .unwrap(),
    ));
    let native = super::super::scripting::create_context();
    let mut globals = ScriptGlobalContext::<HashMap<String, bool>>::new();
    for function in native.functions().iter().skip(globals.functions().len()) {
        globals.register_function(ScriptGlobalFunction::new(
            &function.name,
            Box::new(|name, vm: &mut ScriptVm<HashMap<String, bool>>| {
                match name {
                    "giIMMBegin" => vm.imm = true,
                    "giIMMEnd" => {
                        vm.imm = false;
                        vm.vm_context_mut().insert("completed".into(), true);
                    }
                    "giGetVisibleObject" | "giSetObjectVisible" => {
                        let value = vm.stack_pop::<u32>();
                        let index = vm.resolve_object_index(value).unwrap();
                        let key = vm.get_object(index).unwrap().clone();
                        if name == "giGetVisibleObject" {
                            let visible = vm.vm_context().get(&key).copied().unwrap_or(true);
                            vm.set_ret_value(i32::from(visible));
                        } else {
                            let visible = vm.stack_pop::<i32>() != 0;
                            vm.vm_context_mut().insert(key, visible);
                        }
                    }
                    "gi2DSoundPlay" => {
                        vm.stack_pop::<u32>();
                        vm.stack_pop::<i32>();
                        vm.set_ret_value(0i32);
                    }
                    _ => panic!("unexpected original puzzle syscall {name}"),
                }
                GlobalFunctionState::Completed
            }),
        ));
    }
    let globals = Rc::new(RefCell::new(globals));
    for index in 7022..=7033 {
        let mut vm = ScriptVm::new_idle(globals.clone(), HashMap::new());
        assert!(vm.start_task_script(module.clone(), &format!("func{index}")));
        for _ in 0..300 {
            vm.execute_script_tick(0.1);
            if vm.is_idle() {
                break;
            }
        }
        assert!(vm.is_idle(), "func{index} did not settle");
        assert_eq!(
            vm.vm_context().get("completed"),
            Some(&true),
            "func{index} aborted before its helper completed"
        );
        assert!(
            vm.vm_context().keys().any(|name| name.starts_with("trans")),
            "func{index} did not change a puzzle surface"
        );
    }
}
