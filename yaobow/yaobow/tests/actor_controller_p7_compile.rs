#![cfg(feature = "pal4")]

//! Compile and behavioral regressions for the production party controller.

use crosscom::ComRc;
use p7::interpreter::context::Data;
use radiance::{
    comdef::{IAnimationEventObserverImpl, IComponentImpl},
    components::collision::WorldRayCaster,
    input::{Axis, AxisState, InputEngine, Key, KeyState},
    math::Vec3,
    scene::{CoreEntity, CoreScene, wrap_scene_camera},
    utils::ray_casting::RayCaster,
};
use radiance_scripting::ScriptHost;
#[path = "fixtures/mod.rs"]
mod fixtures;
use shared::openpal4::{
    comdef::{IPal4ActorAnimationController, IPal4ActorAnimationControllerImpl},
    game_context::Pal4GameContext,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub use shared::openpal4;

struct TestAnimation {
    current: Cell<i32>,
    plays: Cell<u32>,
}
shared::ComObject_Pal4ActorAnimationController!(crate::TestAnimation);

impl IComponentImpl for TestAnimation {
    fn on_loading(&self) {}
    fn on_updating(&self, _: f32) {}
    fn on_unloading(&self) {}
}
impl IAnimationEventObserverImpl for TestAnimation {
    fn on_animation_event(&self, _: &str) {}
}
impl IPal4ActorAnimationControllerImpl for TestAnimation {
    fn play_default(&self) {
        self.current.set(0);
    }
    fn unhold(&self) {}
    fn animation_completed(&self) -> bool {
        true
    }
    fn play_by_id(&self, id: i32, _: i32) {
        self.current.set(id);
        self.plays.set(self.plays.get() + 1);
    }
    fn current_id(&self) -> i32 {
        self.current.get()
    }
}

struct NoInput;
impl InputEngine for NoInput {
    fn get_key_state(&self, _: Key) -> KeyState {
        KeyState::default()
    }
    fn get_axis_state(&self, _: Axis) -> AxisState {
        AxisState::default()
    }
}

#[test]
fn actor_controller_p7_compiles() {
    let assets = radiance::asset::AssetManager::new();
    radiance_scripting::mount_engine_bindings(&assets);
    shared::mount_scripts(&assets);
    assets.mount_local(
        "/yaobow/openpal4",
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/openpal4"),
    );

    let host = ScriptHost::new();
    host.set_script_assets(assets);
    host.load_source_from_path("/yaobow/openpal4/actor_controller.p7")
        .expect("actor_controller.p7 must compile against the shared.openpal4 binding");
}

#[test]
fn control_lock_idles_only_current_leader_and_drops_residual_motion() {
    let host = ScriptHost::new();
    host.set_script_assets(fixtures::assets());
    host.load_source(
        r#"
        import radiance;
        import scripting_services;
        import shared.openpal4;
        import yaobow.openpal4.actor_controller as actor;

        pub fn exercise(game: &openpal4.IPal4GameContext,
            input: &scripting_services.IInputService, entity: &radiance.IEntity,
            a0: &openpal4.IPal4ActorAnimationController,
            a1: &openpal4.IPal4ActorAnimationController,
            a2: &openpal4.IPal4ActorAnimationController,
            a3: &openpal4.IPal4ActorAnimationController,
            camera: &radiance.ICameraControl, floor: &radiance.IRayCaster) -> int {
            let leader = game.current_leader();
            let controller = &actor.Pal4PartyController(
                game, input,
                entity, entity, entity, entity,
                a0, a1, a2, a3,
                camera, floor,
                false, 1.0, 0.0, true, 200.0);
            controller.lock_control(true);
            if controller.facing_seeded { return 1; }
            for role in Range(0, 4) {
                let animation = match role { 0 => a0, 1 => a1, 2 => a2, _ => a3 };
                let expected = if role == leader { 0 } else { 2 };
                if animation.current_id() != expected { return 2; }
            }
            if leader < 0 || leader > 3 { return 0; }
            let selected = match leader { 0 => a0, 1 => a1, 2 => a2, _ => a3 };
            selected.play_by_id(3, 0);
            controller.on_updating(0.1);
            if selected.current_id() != 3 { return 3; }
            controller.lock_control(false);
            if selected.current_id() != 3 { return 4; }
            controller.on_updating(0.1);
            if entity.position_x() != 0.0 || entity.position_z() != 0.0 { return 5; }
            if selected.current_id() != 0 { return 6; }
            0
        }
        "#,
    )
    .expect("lock regression must compile against the production controller");
    for leader in [-1, 0, 1, 2, 3, 4] {
        let scene = CoreScene::create();
        let context = Pal4GameContext::create(scene.clone());
        context
            .inner::<Pal4GameContext>()
            .set_current_leader(leader as usize);
        let input = radiance_scripting::services::input::InputService::create(Rc::new(
            RefCell::new(NoInput),
        ));
        let entity = CoreEntity::create("party".to_owned(), true);
        let camera = wrap_scene_camera(scene.clone());
        let mut floor = RayCaster::new();
        floor.add_mesh(
            vec![
                Vec3::new(-100., 0., -100.),
                Vec3::new(-100., 0., 100.),
                Vec3::new(100., 0., 100.),
                Vec3::new(100., 0., -100.),
            ],
            vec![0, 1, 2, 0, 2, 3],
        );
        let floor = WorldRayCaster::create(Rc::new(RefCell::new(floor)));
        let animations: [ComRc<IPal4ActorAnimationController>; 4] = std::array::from_fn(|_| {
            ComRc::from_object(TestAnimation {
                current: Cell::new(2),
                plays: Cell::new(0),
            })
        });
        let mut args = Vec::new();
        for (tag, id) in [
            (
                "shared.openpal4.comdef.IPal4GameContext",
                host.intern(context),
            ),
            (
                "radiance_scripting.comdef.services.IInputService",
                host.intern(input),
            ),
            ("radiance.comdef.IEntity", host.intern(entity)),
        ] {
            args.push(host.foreign_box(tag, id).unwrap());
        }
        for animation in &animations {
            let id = host.intern(animation.clone());
            args.push(
                host.foreign_box("shared.openpal4.comdef.IPal4ActorAnimationController", id)
                    .unwrap(),
            );
        }
        for (tag, id) in [
            ("radiance.comdef.ICameraControl", host.intern(camera)),
            ("radiance.comdef.IRayCaster", host.intern(floor)),
        ] {
            args.push(host.foreign_box(tag, id).unwrap());
        }
        let result = host.call_returning_data("exercise", args).unwrap();
        assert!(
            matches!(result, Data::Int(0)),
            "leader={leader}, result={result:?}"
        );
        for (index, animation) in animations.iter().enumerate() {
            assert_eq!(
                animation.inner::<TestAnimation>().plays.get(),
                if index as i32 == leader { 3 } else { 0 },
                "leader={leader}, role={index}"
            );
        }
    }
}
