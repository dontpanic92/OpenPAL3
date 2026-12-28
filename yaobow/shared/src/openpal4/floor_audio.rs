use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use crosscom::ComRc;
use radiance::{
    audio::{AudioMemorySource, AudioSourceState, Codec},
    comdef::{IEntity, IEntityExt},
    math::{Mat44, Transform, Vec3},
};

use super::{
    asset_loader::AssetLoader, combat::eft_player::effect_rotation_snapshot, session::Pal4Session,
};

#[derive(Default)]
pub(super) struct FloorSurface {
    rgb: Option<[u8; 3]>,
    arena_alpha: u8,
}

impl FloorSurface {
    pub(super) fn refresh(&mut self, prelight: Option<[u32; 3]>) {
        let Some(prelight) = prelight else {
            return;
        };
        let [a, b, c] = prelight.map(|color| {
            let [r, g, b, _] = color.to_le_bytes();
            [r, g, b]
        });
        self.rgb = Some(if a == b || a == c {
            a
        } else if b == c {
            b
        } else {
            [0, 0, 0]
        });

        let [a, b, c] = prelight.map(|color| color.to_le_bytes()[3]);
        self.arena_alpha = if a == b || a == c {
            a
        } else if b == c {
            b
        } else {
            0
        };
    }

    pub(super) fn arena_alpha(&self) -> u8 {
        self.arena_alpha
    }

    pub(super) fn sound(&self) -> Option<&'static str> {
        Some(match self.rgb? {
            [255, 204, 153] => "WF011",
            [153, 51, 0] => "WF013",
            [255, 153, 0] => "WF015",
            [150, 150, 150] | [255, 0, 0] => "WF017",
            [51, 204, 204] => "WF019",
            [255, 255, 255] | [204, 153, 255] | [255, 0, 255] => "WF021",
            [255, 255, 153] => "WF023",
            [128, 128, 0] => "WF037",
            [153, 204, 255] | [51, 102, 255] => "WF039",
            [204, 255, 204] => "WF041",
            [255, 153, 204] => "WF053",
            _ => return None,
        })
    }
}

fn foot_effect(sound: &str) -> Option<&'static str> {
    match sound {
        "WF011" | "WF013" | "WF015" | "WF017" => Some("foot_2"),
        "WF023" | "WF041" | "WF037" => Some("foot_1"),
        "WF021" | "WF039" => Some("foot_0"),
        _ => None,
    }
}

#[derive(Default)]
struct ObstacleFootClock(f32);

impl ObstacleFootClock {
    fn submit(&mut self, delta: f32, surface: Option<&str>) -> Option<&'static str> {
        let elapsed = f64::from(self.0) + f64::from(delta);
        self.0 = elapsed as f32;
        if elapsed < f64::from(0.2_f32) {
            return None;
        }
        let surface = surface?;
        self.0 = 0.;
        foot_effect(surface)
    }
}

type HookTransforms = Vec<Rc<RefCell<Transform>>>;

fn bottom_hook(actor: &ComRc<IEntity>) -> Option<HookTransforms> {
    fn find(entity: &ComRc<IEntity>, path: &mut HookTransforms) -> bool {
        path.push(entity.transform());
        if entity.name().eq_ignore_ascii_case("hook_ef_bottom")
            || entity.children().iter().any(|child| find(child, path))
        {
            return true;
        }
        path.pop();
        false
    }
    let mut path = vec![actor.transform()];
    actor
        .children()
        .iter()
        .any(|child| find(child, &mut path))
        .then_some(path)
}

#[derive(Default)]
pub(super) struct FieldFootVisuals {
    session: Weak<RefCell<Pal4Session>>,
    obstacle_clock: ObstacleFootClock,
    interior_mode: bool,
    controller_mode_zero: bool,
    hooks: [Option<HookTransforms>; 4],
    pending: Vec<FieldFootVisual>,
}

pub(super) struct FieldFootVisual {
    pub name: &'static str,
    pub origin: Vec3,
    pub rotation: Mat44,
}

impl FieldFootVisuals {
    pub(super) fn set_session(&mut self, session: Weak<RefCell<Pal4Session>>) {
        self.session = session;
    }

    fn player_locked(&self) -> bool {
        self.session
            .upgrade()
            .is_some_and(|session| session.borrow().state().player_locked())
    }

    pub(super) fn set_control_mode(&mut self, mode: i32) {
        self.interior_mode = mode == 1;
    }

    pub(super) fn exterior_control(&self) -> bool {
        !self.interior_mode
    }

    pub(super) fn set_controller_mode_zero(&mut self, mode_zero: bool) {
        self.controller_mode_zero = mode_zero;
    }

    pub(super) fn bind_actor(&mut self, index: usize, actor: &ComRc<IEntity>) {
        self.hooks[index] = bottom_hook(actor);
    }

    fn queue(&mut self, actor: usize, effect: &'static str) {
        if !self.exterior_control() || self.controller_mode_zero {
            return;
        }
        let Some(path) = &self.hooks[actor] else {
            return;
        };
        let mut frame = Mat44::new_identity();
        for transform in path {
            frame.multiply(transform.borrow().matrix());
        }
        self.pending.push(FieldFootVisual {
            name: effect,
            origin: Transform::from_matrix(frame).position(),
            rotation: effect_rotation_snapshot(path[0].borrow().matrix()),
        });
    }

    pub(super) fn submit_obstacle(&mut self, actor: usize, delta: f32, surface: &FloorSurface) {
        if let Some(effect) = self.obstacle_clock.submit(delta, surface.sound()) {
            self.queue(actor, effect);
        }
    }

    pub(super) fn take_pending(&mut self) -> Vec<FieldFootVisual> {
        std::mem::take(&mut self.pending)
    }
}

pub(super) struct FieldFootsteps {
    surface: Rc<RefCell<FloorSurface>>,
    visuals: Rc<RefCell<FieldFootVisuals>>,
    transform: Rc<RefCell<Transform>>,
    leader: Rc<Cell<usize>>,
    actor_index: usize,
    sources: Vec<Box<dyn AudioMemorySource>>,
}

impl FieldFootsteps {
    pub(super) fn new(
        surface: Rc<RefCell<FloorSurface>>,
        visuals: Rc<RefCell<FieldFootVisuals>>,
        transform: Rc<RefCell<Transform>>,
        leader: Rc<Cell<usize>>,
        actor_index: usize,
    ) -> Self {
        Self {
            surface,
            visuals,
            transform,
            leader,
            actor_index,
            sources: Vec::new(),
        }
    }

    pub(super) fn on_marker(&mut self, marker: &str, loader: &AssetLoader) {
        if self.leader.get() != self.actor_index
            || !matches!(marker, "FL" | "FR")
            || self.visuals.borrow().player_locked()
        {
            return;
        }
        let Some(sound) = self.surface.borrow().sound() else {
            return;
        };
        self.play_sound(sound, marker, loader);
        if let Some(effect) = foot_effect(sound) {
            self.visuals.borrow_mut().queue(self.actor_index, effect);
        }
    }

    fn play_sound(&mut self, sound: &str, marker: &str, loader: &AssetLoader) {
        let data = match loader.load_sound(sound, "wav") {
            Ok(data) => data,
            Err(error) => {
                log::warn!("PAL4 footstep {sound}: {error:#}");
                return;
            }
        };
        let mut source = loader.audio_engine().create_source();
        let pos = self.transform.borrow().position();
        source.set_data(data, Codec::Wav);
        source.set_relative(false);
        source.set_position([pos.x, pos.y, pos.z]);
        source.set_reference_distance(300.);
        source.set_max_distance(600.);
        source.play(false);
        log::debug!("PAL4 field footstep {marker}: {sound}");
        self.sources.push(source);
    }

    pub(super) fn update(&mut self) {
        self.sources.retain_mut(|source| {
            source.update();
            source.state() != AudioSourceState::Stopped
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obstacle_foot_clock_retains_empty_surface_time_but_discards_overshoot() {
        let mut clock = ObstacleFootClock::default();
        assert_eq!(clock.submit(0.35, None), None);
        assert_eq!(clock.submit(0.01, Some("WF021")), Some("foot_0"));
        assert_eq!(clock.submit(0.19, Some("WF023")), None);
        assert_eq!(clock.submit(0.02, Some("WF019")), None);
        assert_eq!(clock.submit(0.02, Some("WF023")), None);
        assert_eq!(clock.submit(0.2, Some("WF023")), Some("foot_1"));
    }

    #[test]
    fn obstacle_foot_clock_dispatches_only_after_the_wider_sum_reaches_threshold() {
        let mut clock = ObstacleFootClock::default();
        let just_below = f32::from_bits(0.2_f32.to_bits() - 1);
        let three_quarters_ulp = (0.2_f32 - just_below) * 0.75;
        assert_eq!(clock.submit(just_below, Some("WF023")), None);
        assert_eq!(clock.submit(three_quarters_ulp, Some("WF023")), None);
        assert_eq!(clock.submit(0.0, Some("WF023")), Some("foot_1"));
        assert_eq!(clock.submit(0.0, Some("WF023")), None);
    }

    #[test]
    fn scene_suppression_drops_dispatch_without_pausing_the_obstacle_clock() {
        let actor = radiance::scene::CoreEntity::create("leader".into(), true);
        actor.attach(radiance::scene::CoreEntity::create(
            "hook_ef_bottom".into(),
            true,
        ));
        let mut visuals = FieldFootVisuals::default();
        visuals.bind_actor(0, &actor);
        let mut surface = FloorSurface::default();
        surface.refresh(Some([u32::from_le_bytes([255, 204, 153, 255]); 3]));
        visuals.set_control_mode(1);
        visuals.submit_obstacle(0, 0.3, &surface);
        assert!(visuals.take_pending().is_empty());
        visuals.submit_obstacle(0, 0.1, &surface);
        visuals.set_control_mode(0);
        visuals.submit_obstacle(0, 0.05, &surface);
        assert!(visuals.take_pending().is_empty());
        visuals.submit_obstacle(0, 0.06, &surface);
        assert_eq!(visuals.take_pending()[0].name, "foot_2");
    }

    #[test]
    fn exact_rgb_majority_selects_sound_and_disagreement_clears_it() {
        let a = |alpha| u32::from_le_bytes([255, 204, 153, alpha]);
        let b = |alpha| u32::from_le_bytes([153, 51, 0, alpha]);
        let near_a = u32::from_le_bytes([255, 204, 152, 255]);
        let mut surface = FloorSurface::default();
        surface.refresh(Some([a(0), b(0), a(255)]));
        assert_eq!(surface.sound(), Some("WF011"));
        surface.refresh(None);
        assert_eq!(surface.sound(), Some("WF011"));
        surface.refresh(Some([a(51), b(51), near_a]));
        assert_eq!(surface.sound(), None);
        assert_eq!(surface.arena_alpha(), 51);
        surface.refresh(Some([a(0), b(255), b(0)]));
        assert_eq!(surface.sound(), Some("WF013"));
        surface.refresh(Some([near_a, near_a, a(255)]));
        assert_eq!(surface.sound(), None);
    }

    #[test]
    fn arena_alpha_majority_is_independent_of_rgb_and_survives_missing_prelight() {
        let mut surface = FloorSurface::default();
        let a = u32::from_le_bytes([255, 204, 153, 0]);
        let b = u32::from_le_bytes([153, 51, 0, 51]);
        let c = u32::from_le_bytes([255, 255, 255, 51]);
        assert_eq!(surface.arena_alpha(), 0);
        surface.refresh(Some([a, b, c]));
        assert_eq!(surface.arena_alpha(), 51);
        assert_eq!(surface.sound(), None);
        surface.refresh(None);
        assert_eq!(surface.arena_alpha(), 51);
        surface.refresh(Some([a, b, a | 102 << 24]));
        assert_eq!(surface.arena_alpha(), 0);
        assert_eq!(surface.sound(), Some("WF011"));
    }

    #[test]
    #[ignore = "requires original PAL4 assets; set PAL4_ASSET_ROOT"]
    fn original_q01_support_drives_authored_footsteps() {
        use crate::openpal4::{
            actor::{Pal4ActorAnimation, Pal4ActorAnimationConfig, Pal4ActorAnimationController},
            comdef::IPal4ActorAnimationController,
            game_context::Pal4GameContext,
            platforms::tests::UnrenderedFactory,
        };
        use radiance::{
            audio::{AudioEngine, SoftwareAudioEngine},
            comdef::{IAnimationEventObserver, IArmatureComponent, IComponentImpl},
            components::{collision::CollisionWorldComponent, mesh::armature::ArmatureComponent},
            input::{Axis, AxisState, InputEngine, Key, KeyState},
            math::Vec3,
            scene::{CoreScene, IEntityExt, ISceneExt},
        };

        struct UnusedInput;
        impl InputEngine for UnusedInput {
            fn get_key_state(&self, _: Key) -> KeyState {
                unreachable!()
            }
            fn get_axis_state(&self, _: Axis) -> AxisState {
                unreachable!()
            }
        }

        let root = std::env::var("PAL4_ASSET_ROOT").expect("set PAL4_ASSET_ROOT");
        let audio = Rc::new(SoftwareAudioEngine::new_headless(44100));
        let loader = AssetLoader::new(
            Rc::new(UnrenderedFactory(false)),
            audio.clone(),
            Rc::new(RefCell::new(UnusedInput)),
            packfs::init_virtual_fs(&root, None),
        );
        let scene = CoreScene::create();
        let catalog = loader.gameplay_catalog().unwrap();
        assert_eq!(catalog.scene_type("q01", "Q01"), Some(0));
        assert_eq!(catalog.scene_type("Q01", "N01"), Some(1));
        assert_eq!(catalog.scene_type("Q05", "N06"), Some(1));
        assert_eq!(catalog.scene_type("M17", "2"), Some(2));
        assert_eq!(catalog.scene_type("Q01", "missing"), None);
        assert_eq!(catalog.scene_foot_visuals("q01", "Q01"), Some(true));
        assert_eq!(catalog.scene_foot_visuals("Q01", "N01"), Some(false));
        assert_eq!(catalog.scene_foot_visuals("M17", "2"), Some(true));
        assert_eq!(catalog.scene_foot_visuals("Q01", "missing"), None);
        let floor = loader.load_scene_floor("Q01", "Q01").unwrap();
        scene
            .collision_world()
            .inner::<CollisionWorldComponent>()
            .attach_static_floor(&floor);
        let game = Pal4GameContext::create(scene);
        let game = game.inner::<Pal4GameContext>();
        game.set_player_diameters([40.; 4]);

        let actor = loader
            .load_actor("Footstep test actor", "101", Some("C01"))
            .unwrap();
        let armature = actor.get_component(IArmatureComponent::uuid()).unwrap();
        let armature = armature.inner::<ArmatureComponent>();
        let animation = actor
            .get_component(IPal4ActorAnimationController::uuid())
            .unwrap();
        let controller = animation.inner::<Pal4ActorAnimationController>();
        game.foot_visuals.borrow_mut().bind_actor(0, &actor);
        controller.set_field_footsteps(FieldFootsteps::new(
            game.floor_surface.clone(),
            game.foot_visuals.clone(),
            actor.transform(),
            game.leader_index(),
            0,
        ));
        let observer = animation
            .query_interface::<IAnimationEventObserver>()
            .unwrap();
        let markers = loader.load_amf("101", "C03");
        armature.on_updating(0.25);
        assert!(armature.animation_tick() > 0.);
        controller.play(Pal4ActorAnimation::Run, Pal4ActorAnimationConfig::Looping);
        let mut elapsed = 0.;
        for (position, expected_sound, marker) in [
            (Vec3::new(413.08, 61.25, 246.02), "WF011", "FL"),
            (Vec3::new(455.12, 64.66, 193.74), "WF013", "FR"),
        ] {
            let ground_y = game.movement_ground(0, position).unwrap();
            assert!((ground_y - position.y).abs() < 0.05, "{ground_y}");
            assert_eq!(game.floor_surface.borrow().sound(), Some(expected_sound));
            let marker = markers.iter().find(|event| event.name == marker).unwrap();
            actor.set_position(position.x, ground_y, position.z);
            audio.set_listener(
                [position.x, ground_y, position.z],
                [0., 0., -1.],
                [0., 1., 0.],
            );
            let mut pcm = vec![0.; 44_100 * 2];
            observer.on_animation_event("other");
            game.set_current_leader(1);
            observer.on_animation_event(&marker.name);
            game.set_current_leader(0);
            let before_marker = marker.tick - 0.001;
            armature.on_updating(before_marker - elapsed);
            audio.mixer().render_stereo_f32(&mut pcm);
            assert!(game.foot_visuals.borrow_mut().take_pending().is_empty());
            assert!(
                pcm.iter().all(|&sample| sample == 0.),
                "no step before marker"
            );
            armature.on_updating(0.002);
            elapsed = before_marker + 0.002;
            audio.mixer().render_stereo_f32(&mut pcm);
            let visuals = game.foot_visuals.borrow_mut().take_pending();
            assert_eq!(visuals.len(), 1, "{marker:?}");
            assert_eq!(visuals[0].name, "foot_2");
            assert!((visuals[0].origin.x - position.x).abs() < 15.);
            assert!(
                pcm.iter().any(|&sample| sample.abs() > 0.001),
                "{expected_sound}"
            );
        }
        let mut pcm = vec![0.; 44_100 * 2];
        audio.mixer().render_stereo_f32(&mut pcm);
        game.foot_visuals.borrow_mut().set_control_mode(1);
        observer.on_animation_event("FR");
        audio.mixer().render_stereo_f32(&mut pcm);
        assert!(game.foot_visuals.borrow_mut().take_pending().is_empty());
        assert!(pcm.iter().any(|&sample| sample.abs() > 0.001));

        let before_force = actor.transform().borrow().position();
        let step = Vec3::new(1., 0., 0.);
        game.submit_obstacle_force(0, &actor, step, 0.2);
        assert!(actor.transform().borrow().position().x > before_force.x);
        assert!(game.foot_visuals.borrow_mut().take_pending().is_empty());

        game.foot_visuals.borrow_mut().set_control_mode(-1);
        game.submit_obstacle_force(0, &actor, step, 0.1);
        assert!(game.foot_visuals.borrow_mut().take_pending().is_empty());
        game.apply_obstacle_slow(0.5);
        game.submit_obstacle_force(0, &actor, step, 0.1);
        observer.on_animation_event("FR");
        assert!(game.foot_visuals.borrow_mut().take_pending().is_empty());
        assert!(!game.scan_obstacle_slow(0.5));
        game.submit_obstacle_force(0, &actor, step, 0.1);
        assert!(game.foot_visuals.borrow_mut().take_pending().is_empty());
        game.submit_obstacle_force(0, &actor, step, 0.1);
        let visuals = game.foot_visuals.borrow_mut().take_pending();
        assert_eq!(visuals.len(), 1);
        assert_eq!(visuals[0].name, "foot_2");

        let above_wf011 = Vec3::new(413.08, 121.25, 246.02);
        assert!(game.movement_ground(0, above_wf011).is_none());
        game.refresh_script_position_surface(1, above_wf011);
        assert_eq!(game.floor_surface.borrow().sound(), Some("WF013"));
        game.refresh_script_position_surface(0, Vec3::new(413.08, 181.25, 246.02));
        assert_eq!(game.floor_surface.borrow().sound(), Some("WF013"));
        game.refresh_script_position_surface(0, above_wf011);
        assert_eq!(game.floor_surface.borrow().sound(), Some("WF011"));

        audio.mixer().render_stereo_f32(&mut pcm);
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        game.set_session(Rc::downgrade(&session));
        session.borrow_mut().state_mut().set_player_locked(true);
        observer.on_animation_event("FL");
        audio.mixer().render_stereo_f32(&mut pcm);
        assert!(pcm.iter().all(|&sample| sample == 0.));
        assert!(game.foot_visuals.borrow_mut().take_pending().is_empty());

        session.borrow_mut().state_mut().set_player_locked(false);
        observer.on_animation_event("FR");
        audio.mixer().render_stereo_f32(&mut pcm);
        assert!(pcm.iter().any(|&sample| sample.abs() > 0.001));
        assert_eq!(
            game.foot_visuals.borrow_mut().take_pending()[0].name,
            "foot_2"
        );
    }
}
