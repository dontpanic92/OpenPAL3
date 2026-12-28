use std::{cell::Cell, time::Instant};

use crosscom::ComRc;
use radiance::comdef::{ICameraControl, IComponentImpl, IEntity, IEntityExt};
use radiance::input::Key;
use radiance::math::Vec3;
use radiance_scripting::comdef::services::IInputService;

use super::camera_collision::CameraAxes;
use super::comdef::{
    IPal4ActorAnimationController, IPal4ActorController, IPal4ActorControllerImpl, IPal4GameContext,
};
use super::game_context::Pal4GameContext;
use super::leap::{LeapStep, SpacePulse};
use super::scene::{PlayerEntities, actor_animation_controller};
use super::session::FieldLocomotion;

const KEY_SPACE: i32 = 0;
const KEY_A: i32 = 1;
const KEY_D: i32 = 4;
const KEY_E: i32 = 5;
const KEY_Q: i32 = 17;
const KEY_S: i32 = 19;
const KEY_W: i32 = 23;
const KEY_UP: i32 = 40;
const WALK_KEYS: [i32; 5] = [KEY_W, KEY_UP, KEY_S, KEY_A, KEY_D];
const AXIS_LX: i32 = 0;
const AXIS_LY: i32 = 1;
const AXIS_RX: i32 = 2;
const MOUSE_RIGHT: i32 = 1;
const OBSTACLE_SLOW_SPEED: f32 = 169.9 * 0.4;
const GAMEPAD_CAMERA_ROTATE_SPEED: f32 = 1.5;
const KEYBOARD_CAMERA_YAW_SPEED: f32 = 200.;
const LEAP_MARKER_YAW_SPEED: f32 = 200.;
const DEADZONE: f32 = 0.1;
const TURN_RATE: f32 = 14.;
const MOVE_EPSILON: f32 = 0.01;
const TURN_PIVOT_DOT: f32 = 0.1;
const MOUSE_YAW_SENS: f32 = 0.005;
const MOUSE_PITCH_SENS: f32 = 1.;
const WHEEL_DISTANCE_STEP: f32 = 30.;
const MIN_DIST: f32 = 100.;
const MAX_DIST: f32 = 800.;
const MIN_HEIGHT: f32 = 50.;
const MAX_HEIGHT: f32 = 600.;
const ANIM_IDLE: i32 = 0;
const ANIM_WALK: i32 = 1;
const ANIM_RUN: i32 = 2;
const ANIM_CFG_LOOPING: i32 = 1;

pub(crate) struct Pal4PartyController {
    game: ComRc<IPal4GameContext>,
    input: ComRc<IInputService>,
    entities: PlayerEntities,
    factory_animations: Option<[ComRc<IPal4ActorAnimationController>; 4]>,
    camera: ComRc<ICameraControl>,
    leap_marker: Option<ComRc<IEntity>>,
    leap_input: Cell<SpacePulse>,
    keyboard_walk: Cell<KeyboardWalk>,
    locked: Cell<bool>,
    facing: Cell<[f32; 2]>,
    facing_seeded: Cell<bool>,
}

ComObject_Pal4ActorController!(super::Pal4PartyController);

impl Pal4PartyController {
    pub fn create(
        game: ComRc<IPal4GameContext>,
        input: ComRc<IInputService>,
        entities: PlayerEntities,
        factory_animations: Option<[ComRc<IPal4ActorAnimationController>; 4]>,
        camera: ComRc<ICameraControl>,
        leap_marker: Option<ComRc<IEntity>>,
    ) -> ComRc<IPal4ActorController> {
        ComRc::from_object(Self {
            game,
            input,
            entities,
            factory_animations,
            camera,
            leap_marker,
            leap_input: Cell::default(),
            keyboard_walk: Cell::new(KeyboardWalk::Live),
            locked: Cell::new(true),
            facing: Cell::new([0., 1.]),
            facing_seeded: Cell::new(false),
        })
    }

    pub(super) fn reset_keyboard_walk(&self) {
        self.keyboard_walk.set(KeyboardWalk::ResetFrame);
    }

    fn sample_walk_keys(&self) -> WalkKeys {
        let keys = WALK_KEYS.map(|key| self.input.key_down(key));
        let mut state = self.keyboard_walk.get();
        let keys = state.sample(keys);
        self.keyboard_walk.set(state);
        keys
    }

    fn leader(&self) -> Option<usize> {
        let leader = self.game.current_leader();
        (0..4).contains(&leader).then_some(leader as usize)
    }

    fn update_leap_marker(&self, target: Option<Vec3>, dt: f32) {
        let Some(marker) = self.leap_marker.as_ref() else {
            return;
        };
        if let Some(target) = target {
            marker.set_position(target.x, target.y, target.z);
            if dt.is_finite() && dt > 0. {
                marker
                    .transform()
                    .borrow_mut()
                    .rotate_axis_angle_local(&Vec3::UP, (LEAP_MARKER_YAW_SPEED * dt).to_radians());
            }
        }
        marker.set_visible(target.is_some());
    }

    fn animation(&self, slot: usize) -> Option<ComRc<IPal4ActorAnimationController>> {
        if let Some(animations) = &self.factory_animations {
            return Some(animations[slot].clone());
        }
        actor_animation_controller(&self.entities.borrow()[slot])
    }

    fn update_camera(&self, leader: usize, position: Vec3, dt: f32) {
        let game = self.game.inner::<Pal4GameContext>();
        let dt = game.camera_tick_delta(dt);
        if !dt.is_finite() || dt <= 0. {
            return;
        }
        let manual_locked = game.manual_camera_locked();
        let comma = self.input.key_down(Key::Comma as i32);
        let period = self.input.key_down(Key::Period as i32);
        let keyboard_yaw = if manual_locked {
            0.
        } else if comma || (!period && self.input.key_down(KEY_Q)) {
            KEYBOARD_CAMERA_YAW_SPEED * dt
        } else if period || self.input.key_down(KEY_E) {
            -KEYBOARD_CAMERA_YAW_SPEED * dt
        } else {
            0.
        };
        if !self.game.camera_follow_enabled() {
            if keyboard_yaw != 0. {
                self.game.rotate_fixed_camera_yaw(keyboard_yaw);
            }
            return;
        }
        let mut rotation = self.game.camera_orbit_rotation();
        let mut height = self.game.camera_orbit_height();
        let mut distance = self.game.camera_orbit_distance();
        if !manual_locked {
            let base_rotation = rotation;
            rotation += keyboard_yaw.to_radians();
            let raw_rx = self.input.axis(AXIS_RX);
            if raw_rx > DEADZONE || raw_rx < -DEADZONE {
                rotation -= GAMEPAD_CAMERA_ROTATE_SPEED * dt * raw_rx;
            }
            let dragging = self.input.mouse_button_down(MOUSE_RIGHT);
            if self.input.key_down(Key::Control as i32) {
                let mut claim = game.field_claim.borrow_mut();
                if !claim.peek.active {
                    claim.peek.arm(base_rotation, height);
                }
            }
            if dragging {
                rotation -= self.input.mouse_delta_x() * MOUSE_YAW_SENS;
            }
            if rotation < 0. {
                rotation += std::f32::consts::TAU;
            }
            if rotation > std::f32::consts::TAU {
                rotation -= std::f32::consts::TAU;
            }
            if dragging {
                let dmy = self.input.mouse_delta_y();
                if dmy != 0. {
                    height = (height + dmy * MOUSE_PITCH_SENS).clamp(MIN_HEIGHT, MAX_HEIGHT);
                }
            }
            let wheel = self.input.mouse_wheel();
            if wheel != 0. {
                distance = (distance - wheel * WHEEL_DISTANCE_STEP).clamp(MIN_DIST, MAX_DIST);
            }
            self.game.set_camera_orbit(rotation, height, distance);
        }

        let (sr, cr) = rotation.sin_cos();
        let target =
            super::game_context::field_camera_target(position, game.player_diameters()[leader]);
        let offset = Vec3::new(distance * (cr + sr), height, distance * (cr - sr));
        let desired = height.hypot(distance * std::f32::consts::SQRT_2);
        let away = Vec3::normalized(&offset);
        let right = Vec3::normalized(&Vec3::new(cr - sr, 0., -cr - sr));
        let axes = CameraAxes {
            target,
            away,
            right,
            up: Vec3::cross(&away, &right),
        };
        let radius = game.follow_camera_radius(&axes, desired, dt);
        let eye = axes.eye(radius);
        self.camera.set_position(eye.x, eye.y, eye.z);
        self.camera.look_at(target.x, target.y, target.z);
        self.game.set_camera_target(target.x, target.y, target.z);
    }
}

impl IComponentImpl for Pal4PartyController {
    fn on_loading(&self) {}
    fn on_unloading(&self) {}

    fn on_updating(&self, dt: f32) {
        let game = self.game.inner::<Pal4GameContext>();
        if !game.field_arena_ready() {
            return;
        }
        let walk_keys = self.sample_walk_keys();
        let mut pulse = self.leap_input.get();
        let input = pulse.sample(self.input.key_down(KEY_SPACE), Instant::now());
        self.leap_input.set(pulse);
        let Some(leader) = self.leader() else {
            self.update_leap_marker(None, 0.);
            return;
        };
        let locked = self.locked.get();
        let slowed = !locked && game.scan_obstacle_slow(dt);
        if locked
            || self.game.menu_input_blocked()
            || self.input.key_pressed(38)
            || self.input.key_pressed(43)
        {
            game.leaps[leader].borrow_mut().cancel_preview();
            self.update_leap_marker(None, 0.);
            return;
        }
        let entity = self.entities.borrow()[leader].clone();
        let Some(anim) = self.animation(leader) else {
            return;
        };
        let cx = entity.position_x();
        let cy = entity.position_y();
        let cz = entity.position_z();
        let from = Vec3::new(cx, cy, cz);
        let field_dt = game.field_tick_delta(dt);
        let (leap, preview) = {
            let mut leap = game.leaps[leader].borrow_mut();
            let transform = entity.transform();
            let transform = transform.borrow();
            let matrix = transform.matrix();
            let facing = Vec3::normalized(&Vec3::new(matrix[0][2], 0., matrix[2][2]));
            // PartyRoot is identity; the live actor matrix includes placements
            // made before the scene publishes its cached world transforms.
            let flight_center = if leap.in_flight() {
                game.player_local_center(leader)
                    .map(|center| Vec3::crossed_mat(&center, matrix))
            } else {
                None
            };
            drop(transform);
            let frame =
                leap.select_frame(game, leader, facing.norm2() != 0., field_dt, input, || {
                    anim.animation_completed()
                });
            let step =
                leap.advance_frame(game, leader, from, facing, flight_center, field_dt, frame);
            (step, leap.preview_ground())
        };
        self.update_leap_marker(preview, field_dt);
        if !matches!(leap, LeapStep::Walk) {
            let mut position = from;
            match leap {
                LeapStep::Takeoff | LeapStep::Land(_) => {
                    let name = if let LeapStep::Land(hit) = leap {
                        position = hit;
                        "C06_2"
                    } else {
                        "C06_1"
                    };
                    anim.inner::<super::actor::Pal4ActorAnimationController>()
                        .play_action(name, super::actor::Pal4ActorAnimationConfig::OneTime);
                    if matches!(leap, LeapStep::Takeoff) {
                        game.reset_field_animation_rate(leader);
                    }
                }
                LeapStep::Airborne(to) | LeapStep::Fall(to) => position = to,
                LeapStep::Hold | LeapStep::Walk => {}
            }
            entity.set_position(position.x, position.y, position.z);
            #[cfg(vulkan)]
            super::field_order::mark_holder_write(&entity);
            self.update_camera(leader, position, dt);
            return;
        }

        // Special field cursor claim (0x00424ab0 != 0) suppresses ordinary
        // walk on this tick without mutating input edges, and restores any
        // saved Ctrl-peek pose immediately without seeking.
        if game.walk_suppressed_this_tick() {
            game.apply_pending_peek_restore();
            self.update_camera(leader, from, dt);
            return;
        }

        let [mut lx, mut lz] = match WalkInput::sample(walk_keys, &self.input) {
            WalkInput::Idle => [0., 0.],
            WalkInput::Requested(direction) => direction,
        };
        let local_mag_sq = lx * lx + lz * lz;
        if local_mag_sq > 0. {
            let mag = local_mag_sq.sqrt();
            lx /= mag;
            lz /= mag;
        }
        let mut dx = self.camera.right_x() * lx + self.camera.forward_x() * lz;
        let mut dz = self.camera.right_z() * lx + self.camera.forward_z() * lz;
        let world_mag_sq = dx * dx + dz * dz;
        if world_mag_sq > 0. {
            let mag = world_mag_sq.sqrt();
            dx /= mag;
            dz /= mag;
        }
        let has_input = world_mag_sq > 0.;
        if has_input {
            game.on_ordinary_movement_entry();
        }
        let [mut fx, mut fz] = self.facing.get();
        if has_input {
            if !self.facing_seeded.get() {
                fx = dx;
                fz = dz;
                self.facing_seeded.set(true);
            } else {
                let max_step = TURN_RATE * dt;
                let (sin_step, cos_step) = max_step.sin_cos();
                if fx * dx + fz * dz >= cos_step {
                    fx = dx;
                    fz = dz;
                } else {
                    let sign = if fx * dz - fz * dx >= 0. { 1. } else { -1. };
                    let sa = sign * sin_step;
                    let rfx = fx * cos_step - fz * sa;
                    let rfz = fx * sa + fz * cos_step;
                    let mag = (rfx * rfx + rfz * rfz).sqrt();
                    if mag > 0. {
                        fx = rfx / mag;
                        fz = rfz / mag;
                    }
                }
            }
            self.facing.set([fx, fz]);
        }
        let mut forward_gate = 0.;
        if has_input {
            let align = fx * dx + fz * dz;
            if align > TURN_PIVOT_DOT {
                forward_gate = ((align - TURN_PIVOT_DOT) / (1. - TURN_PIVOT_DOT)).min(1.);
            }
        }
        let mode = self.game.field_locomotion_mode();
        let Some(&locomotion) = FieldLocomotion::ALL.get(mode as usize) else {
            log::warn!("Invalid PAL4 field locomotion mode {mode}");
            return;
        };
        let (mode_speed, gait) = if slowed {
            (OBSTACLE_SLOW_SPEED, FieldLocomotion::Walk)
        } else {
            (locomotion.player_speed(), locomotion)
        };
        let move_animation = if gait == FieldLocomotion::Walk {
            ANIM_WALK
        } else {
            ANIM_RUN
        };
        let speed = mode_speed * forward_gate;
        let moving = speed > MOVE_EPSILON;
        let step = speed * dt;
        // Equal retail clock samples still run the selected walk action.
        let selected_zero_delta = has_input && dt == 0.;
        let selected_stride = moving || selected_zero_delta;
        if selected_stride {
            game.set_field_gait_rate(leader, gait);
            if anim.current_id() != move_animation {
                anim.play_by_id(move_animation, ANIM_CFG_LOOPING);
            }
        }
        let forward = super::scene::actor_forward(entity.transform().borrow().matrix());
        let resolved = game.resolve_walk_step(
            leader,
            from,
            Vec3::new(step * fx, 0., step * fz),
            selected_zero_delta,
            Some(forward),
        );
        if game.take_leap_preview_hide(leader) {
            game.leaps[leader].borrow_mut().hide_preview();
            self.update_leap_marker(None, 0.);
        }
        let mut accepted = [cx, cy, cz];
        if selected_stride {
            let target = Vec3::add(&from, &resolved);
            if let Some(new_y) = game.movement_ground(leader, target) {
                let (tx, tz) = (target.x, target.z);
                if selected_zero_delta {
                    entity.set_position(tx, new_y, tz);
                } else {
                    entity.set_position_and_look_at(tx, new_y, tz, tx - fx, new_y, tz - fz);
                }
                #[cfg(vulkan)]
                super::field_order::mark_holder_write(&entity);
                accepted = [tx, new_y, tz];
            }
        } else if anim.current_id() != ANIM_IDLE {
            anim.play_by_id(ANIM_IDLE, ANIM_CFG_LOOPING);
        }
        self.update_camera(leader, Vec3::from(accepted), dt);
    }
}

type WalkKeys = [bool; WALK_KEYS.len()];

#[derive(Clone, Copy)]
enum KeyboardWalk {
    Live,
    ResetFrame,
    Requalifying(WalkKeys),
}

impl KeyboardWalk {
    fn sample(&mut self, keys: WalkKeys) -> WalkKeys {
        match *self {
            Self::Live => keys,
            Self::ResetFrame => {
                // Ready runs after this frame's input sample, which retail clears.
                *self = Self::Requalifying([false; WALK_KEYS.len()]);
                [false; WALK_KEYS.len()]
            }
            Self::Requalifying(previous) => {
                let accepted = std::array::from_fn(|i| previous[i] && keys[i]);
                *self = if accepted.iter().any(|&down| down) {
                    Self::Live
                } else {
                    Self::Requalifying(keys)
                };
                accepted
            }
        }
    }
}

enum WalkInput {
    Idle,
    Requested([f32; 2]),
}

impl WalkInput {
    fn sample([forward, up, back, left, right]: WalkKeys, input: &IInputService) -> Self {
        let forward = forward || up;
        let [stick_x, stick_y] = [AXIS_LX, AXIS_LY].map(|axis| input.axis(axis));
        let x_active = stick_x > DEADZONE || stick_x < -DEADZONE;
        let y_active = stick_y > DEADZONE || stick_y < -DEADZONE;
        if !(forward || back || left || right || x_active || y_active) {
            return Self::Idle;
        }

        let lx = f32::from(i8::from(right) - i8::from(left)) + if x_active { stick_x } else { 0. };
        let lz =
            f32::from(i8::from(back) - i8::from(forward)) - if y_active { stick_y } else { 0. };
        Self::Requested([lx, lz])
    }
}

impl IPal4ActorControllerImpl for Pal4PartyController {
    fn lock_control(&self, lock: bool) {
        self.locked.set(lock);
        let leader = self.leader();
        if lock {
            self.facing_seeded.set(false);
            if let Some(leader) = leader
                && let Some(anim) = self.animation(leader)
            {
                if !self.game.inner::<Pal4GameContext>().leap_in_flight(leader)
                    && anim.current_id() != ANIM_IDLE
                {
                    anim.play_by_id(ANIM_IDLE, ANIM_CFG_LOOPING);
                }
            }
        }
        if let Some(leader) = leader {
            self.game
                .inner::<Pal4GameContext>()
                .reset_field_animation_rate(leader);
        }
    }
}

#[cfg(test)]
struct TestAnimation {
    current: Cell<i32>,
    plays: Cell<u32>,
}

#[cfg(test)]
ComObject_Pal4ActorAnimationController!(super::TestAnimation);

#[cfg(test)]
impl IComponentImpl for TestAnimation {
    fn on_loading(&self) {}
    fn on_updating(&self, _: f32) {}
    fn on_unloading(&self) {}
}

#[cfg(test)]
impl radiance::comdef::IAnimationEventObserverImpl for TestAnimation {
    fn on_animation_event(&self, _: &str) {}
}

#[cfg(test)]
impl super::comdef::IPal4ActorAnimationControllerImpl for TestAnimation {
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

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use radiance::{
        comdef::IComponent,
        components::collision::CollisionWorldComponent,
        input::{Axis, AxisState, InputEngine, Key, KeyState, SyntheticInputBridge},
        scene::{CoreEntity, CoreScene, ISceneExt, wrap_scene_camera},
    };
    use radiance_scripting::services::InputService;

    use super::super::platforms::tests::UnrenderedFactory;
    use super::*;
    use radiance::comdef::IEntity;

    struct Input;
    impl InputEngine for Input {
        fn get_key_state(&self, _: Key) -> KeyState {
            KeyState::default()
        }
        fn get_axis_state(&self, _: Axis) -> AxisState {
            AxisState::default()
        }
    }

    type TestParty = (
        ComRc<IPal4ActorController>,
        [ComRc<IPal4ActorAnimationController>; 4],
        [ComRc<IEntity>; 4],
        ComRc<IPal4GameContext>,
    );

    fn setup(floor_y: f32) -> TestParty {
        setup_with_keys(floor_y, &[Key::W])
    }

    fn setup_with_keys(floor_y: f32, keys: &[Key]) -> TestParty {
        setup_in_scene(CoreScene::create(), floor_y, keys)
    }

    fn setup_in_scene(
        scene: ComRc<radiance::comdef::IScene>,
        floor_y: f32,
        keys: &[Key],
    ) -> TestParty {
        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
            RefCell::new(Input),
        ))));
        for &key in keys {
            input.borrow().press_down(key);
        }
        setup_with_input(scene, floor_y, input)
    }

    fn setup_with_input(
        scene: ComRc<radiance::comdef::IScene>,
        floor_y: f32,
        input: Rc<RefCell<SyntheticInputBridge>>,
    ) -> TestParty {
        let game = Pal4GameContext::create(scene.clone());
        game.inner::<Pal4GameContext>()
            .set_player_diameters([80., 40., 80., 80.]);
        let world = scene.collision_world();
        let world = world.inner::<CollisionWorldComponent>();
        let floor = radiance::debug::create_box_entity2(
            Rc::new(UnrenderedFactory(false)),
            [(-100., -100.), (-100., 100.), (100., 100.), (100., -100.)]
                .into_iter()
                .cycle()
                .take(8)
                .map(|(x, z)| Vec3::new(x, floor_y, z))
                .collect(),
        );
        world.attach_static_floor(&floor);
        let camera = wrap_scene_camera(scene);
        let entities = std::array::from_fn(|_| CoreEntity::create("party".into(), true));
        let animations: [ComRc<IPal4ActorAnimationController>; 4] = std::array::from_fn(|_| {
            ComRc::from_object(TestAnimation {
                current: Cell::new(2),
                plays: Cell::new(0),
            })
        });
        let controller = Pal4PartyController::create(
            game.clone(),
            InputService::create(input),
            Rc::new(RefCell::new(entities.clone())),
            Some(animations.clone()),
            camera,
            None,
        );
        (controller, animations, entities, game)
    }

    #[test]
    fn ready_keyboard_walk_requires_two_down_samples_without_waiting_for_release() {
        for key in [Key::W, Key::Up] {
            for (samples, expected) in [
                (
                    [true, true, true, true, false],
                    [false, false, true, true, false],
                ),
                (
                    [true, false, true, true, false],
                    [false, false, false, true, false],
                ),
                (
                    [false, true, true, true, false],
                    [false, false, true, true, false],
                ),
                ([false; 5], [false; 5]),
            ] {
                let input = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
                    RefCell::new(Input),
                ))));
                let (controller, _, entities, _) =
                    setup_with_input(CoreScene::create(), 0., input.clone());
                controller.lock_control(false);
                if samples[0] {
                    input.borrow().press_down(key);
                    controller.on_updating(0.016);
                    assert!(entities[0].position_z() < 0.);
                    input.borrow().end_frame();
                }
                controller
                    .inner::<Pal4PartyController>()
                    .reset_keyboard_walk();

                let mut held = samples[0];
                for (scan, (down, moves)) in samples.into_iter().zip(expected).enumerate() {
                    if down != held {
                        if down {
                            input.borrow().press_down(key);
                        } else {
                            input.borrow().release(key);
                        }
                        held = down;
                    }
                    let before = entities[0].position_z();
                    controller.on_updating(0.016);
                    assert_eq!(
                        entities[0].position_z() < before,
                        moves,
                        "{key:?}, {samples:?}, scan {scan}"
                    );
                    input.borrow().end_frame();
                }
            }
        }
    }

    #[test]
    fn ready_reset_does_not_gate_stick_movement() {
        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
            RefCell::new(Input),
        ))));
        input.borrow().set_axis(Axis::LeftStickY, 1.);
        let (controller, _, entities, _) = setup_with_input(CoreScene::create(), 0., input);
        controller.lock_control(false);
        controller
            .inner::<Pal4PartyController>()
            .reset_keyboard_walk();
        controller.on_updating(0.016);
        assert!(entities[0].position_z() < 0.);
    }

    #[test]
    fn walk_request_distinguishes_opposing_directions_from_idle_before_projection() {
        for (keys, expected) in [
            (&[][..], None),
            (&[Key::W][..], Some([0., -1.])),
            (&[Key::W, Key::A, Key::S, Key::D][..], Some([0., 0.])),
        ] {
            let (controller, _, _, _) = setup_with_keys(0., keys);
            let controller = controller.inner::<Pal4PartyController>();
            let request = match WalkInput::sample(controller.sample_walk_keys(), &controller.input)
            {
                WalkInput::Idle => None,
                WalkInput::Requested(direction) => Some(direction),
            };
            assert_eq!(request, expected);
        }
    }

    #[test]
    fn zero_delta_direction_separates_from_wall_only_with_valid_support() {
        use radiance::{
            comdef::IStaticMeshComponent,
            components::mesh::{Geometry, StaticMeshComponent},
            rendering::SimpleMaterialDef,
        };

        for (keys, floor_y, expected_x, expected_animation) in [
            (&[Key::W][..], 0., -18., ANIM_RUN),
            (&[][..], 0., -12., ANIM_IDLE),
            (&[Key::W][..], -200., -12., ANIM_RUN),
        ] {
            let scene = CoreScene::create();
            let wall = CoreEntity::create("wall".into(), true);
            let mesh = Geometry::new(
                &[
                    Vec3::new(0., 0., -100.),
                    Vec3::new(0., 100., -100.),
                    Vec3::new(0., 100., 100.),
                    Vec3::new(0., 0., 100.),
                ],
                None,
                &[],
                vec![0, 1, 2, 0, 2, 3],
                SimpleMaterialDef::create2("wall", None),
            );
            wall.add_component(
                IStaticMeshComponent::uuid(),
                ComRc::from_object(StaticMeshComponent::new(
                    wall.clone(),
                    vec![mesh],
                    Rc::new(UnrenderedFactory(false)),
                )),
            );
            scene
                .collision_world()
                .inner::<CollisionWorldComponent>()
                .attach_collider(&wall);
            let (controller, animations, entities, _) = setup_in_scene(scene, floor_y, keys);
            controller.lock_control(false);
            entities[0].set_position(-12., 0., 0.);
            animations[0].play_by_id(ANIM_IDLE, ANIM_CFG_LOOPING);
            controller.on_updating(0.);
            assert!(
                (entities[0].position_x() - expected_x).abs() < 1e-4,
                "{keys:?}, floor {floor_y}: expected X={expected_x}, got {}",
                entities[0].position_x()
            );
            assert_eq!(entities[0].position_y(), 0.);
            assert_eq!(animations[0].current_id(), expected_animation);
        }
    }

    #[test]
    fn following_camera_keyboard_yaw_matches_retail_rate_and_precedence() {
        for (keys, expected_degrees) in [
            (&[][..], 45_f32),
            (&[Key::Q][..], 70.),
            (&[Key::E][..], 20.),
            (&[Key::Q, Key::E][..], 70.),
            (&[Key::Comma][..], 70.),
            (&[Key::Period][..], 20.),
        ] {
            let (controller, _, _, game) = setup_with_keys(0., keys);
            let session = Rc::new(RefCell::new(super::super::session::Pal4Session::new()));
            game.inner::<Pal4GameContext>()
                .set_session(Rc::downgrade(&session));
            game.set_camera_orbit(0., 35., 100.);
            let controller = controller.inner::<Pal4PartyController>();
            controller.update_camera(0, Vec3::new(0., 0., 0.), 0.125);
            let camera = &controller.camera;
            let bearing = camera.forward_x().atan2(camera.forward_z()).to_degrees();
            assert!((bearing - expected_degrees).abs() < 1e-4, "{bearing}");
            let expected_y = 35. / 35_f32.hypot(100. * std::f32::consts::SQRT_2);
            assert!((camera.forward_y() - expected_y).abs() < 1e-5);
        }
    }

    #[test]
    fn fixed_camera_keyboard_yaw_keeps_the_pivot_instead_of_seeking_the_actor() {
        let target = Vec3::new(10., 20., 30.);
        for (keys, z) in [
            (&[Key::Q][..], -12.261826),
            (&[Key::E][..], 72.261826),
            (&[Key::Q, Key::E][..], -12.261826),
            (&[Key::Comma][..], -12.261826),
            (&[Key::Period][..], 72.261826),
            (&[Key::Comma, Key::Period][..], -12.261826),
            (&[Key::Q, Key::Period][..], 72.261826),
        ] {
            let scene = CoreScene::create();
            let (controller, _, _, game) = setup_in_scene(scene.clone(), 0., keys);
            let session = Rc::new(RefCell::new(super::super::session::Pal4Session::new()));
            game.inner::<Pal4GameContext>()
                .set_session(Rc::downgrade(&session));
            session.borrow_mut().state_mut().set_player_locked(false);
            session.borrow_mut().state_mut().set_camera_auto_seek(false);
            scene
                .camera_mut()
                .transform_mut()
                .set_position(&Vec3::new(110., 70., 30.))
                .look_at(&target);
            game.set_camera_target(target.x, target.y, target.z);

            controller.inner::<Pal4PartyController>().update_camera(
                0,
                Vec3::new(1000., 500., 2000.),
                0.125,
            );

            let camera = scene.camera();
            let transform = camera.transform();
            assert!(Vec3::sub(&transform.position(), &Vec3::new(100.63078, 70., z)).norm() < 0.001);
            assert!((Vec3::sub(&transform.position(), &target).norm() - 111.8034).abs() < 0.001);
            assert!(super::super::vm_context::camera_faces_target(
                transform, target
            ));
            assert!(!game.camera_follow_enabled());
        }
    }

    #[test]
    fn room_and_field_preserve_the_entry_eye_until_the_arena_is_ready() {
        for manual_camera_locked in [true, false] {
            let scene = CoreScene::create();
            let (controller, _, players, game) = setup_in_scene(scene.clone(), 0., &[Key::Q]);
            let session = Rc::new(RefCell::new(super::super::session::Pal4Session::new()));
            let game_ctx = game.inner::<Pal4GameContext>();
            game_ctx.set_session(Rc::downgrade(&session));
            game_ctx.set_manual_camera_locked(manual_camera_locked);
            controller.lock_control(false);
            let eye = Vec3::new(20., 50., 100.);
            scene.camera_mut().transform_mut().set_position(&eye);
            scene.inner::<CoreScene>().set_visible(false);
            controller.on_updating(0.016);
            assert_eq!(
                Vec3::sub(&scene.camera().transform().position(), &eye).norm2(),
                0.
            );
            assert!(session.borrow().state().camera_target().is_none());

            scene.inner::<CoreScene>().set_visible(true);
            game_ctx.set_camera_tick_delta(0.);
            controller.on_updating(0.016);
            assert_eq!(
                Vec3::sub(&scene.camera().transform().position(), &eye).norm2(),
                0.
            );
            game_ctx.set_camera_tick_delta(0.016);
            controller.on_updating(0.016);
            let target = session.borrow().state().camera_target().unwrap();
            assert_eq!(
                [target.x, target.z],
                [players[0].position_x(), players[0].position_z()]
            );
            assert_eq!(game.camera_orbit_rotation() == 0., manual_camera_locked);
        }
    }

    #[test]
    fn interior_camera_lock_blocks_manual_rotation_and_peek_while_following_leader() {
        let scene = CoreScene::create();
        let (controller, _, _, game) =
            setup_in_scene(scene.clone(), 0., &[Key::Comma, Key::Q, Key::Control]);
        let session = Rc::new(RefCell::new(super::super::session::Pal4Session::new()));
        let game_ctx = game.inner::<Pal4GameContext>();
        game_ctx.set_session(Rc::downgrade(&session));
        session.borrow_mut().state_mut().set_player_locked(false);
        session.borrow_mut().state_mut().set_camera_mode(2);
        session.borrow_mut().state_mut().set_camera_auto_seek(true);
        let initial_orbit = [
            game.camera_orbit_rotation(),
            game.camera_orbit_height(),
            game.camera_orbit_distance(),
        ];

        // Interior lock blocks keyboard yaw and Ctrl-peek, but still follows the leader.
        game_ctx.set_manual_camera_locked(true);
        let leader_pos = Vec3::new(120., 10., -45.);
        controller
            .inner::<Pal4PartyController>()
            .update_camera(0, leader_pos, 0.125);
        assert_eq!(
            [
                game.camera_orbit_rotation(),
                game.camera_orbit_height(),
                game.camera_orbit_distance(),
            ],
            initial_orbit
        );
        assert!(!game_ctx.field_claim.borrow().peek.active);
        let target = session.borrow().state().camera_target().unwrap();
        assert!((target.x - leader_pos.x).abs() < 1e-3);
        assert!((target.z - leader_pos.z).abs() < 1e-3);

        // Fixed-camera yaw is also blocked while manual_camera_locked is set.
        session.borrow_mut().state_mut().set_camera_auto_seek(false);
        let fixed_eye = Vec3::new(110., 70., 30.);
        let fixed_target = Vec3::new(10., 20., 30.);
        scene
            .camera_mut()
            .transform_mut()
            .set_position(&fixed_eye)
            .look_at(&fixed_target);
        game.set_camera_target(fixed_target.x, fixed_target.y, fixed_target.z);
        controller
            .inner::<Pal4PartyController>()
            .update_camera(0, leader_pos, 0.125);
        game.rotate_fixed_camera_yaw(25.);
        assert!(Vec3::sub(&scene.camera().transform().position(), &fixed_eye).norm() < 1e-4);

        // Unlocking restores manual yaw and Ctrl-peek arming.
        session.borrow_mut().state_mut().set_camera_auto_seek(true);
        game_ctx.set_manual_camera_locked(false);
        controller
            .inner::<Pal4PartyController>()
            .update_camera(0, leader_pos, 0.125);
        assert_ne!(game.camera_orbit_rotation(), initial_orbit[0]);
        assert!(game_ctx.field_claim.borrow().peek.active);
    }

    #[test]
    fn obstacle_slow_uses_the_retail_walk_speed_and_clip_until_released() {
        let (controller, animations, entities, game) = setup(0.);
        let controller = controller.inner::<Pal4PartyController>();
        let game = game.inner::<Pal4GameContext>();
        let actor = &entities[0];
        controller.locked.set(false);
        game.apply_obstacle_slow(0.225);

        let from = actor.transform().borrow().position();
        controller.on_updating(0.016);
        let slowed = actor.transform().borrow().position();
        assert!(
            ((slowed.x - from.x).hypot(slowed.z - from.z) - OBSTACLE_SLOW_SPEED * 0.016).abs()
                < 1e-4
        );
        assert_eq!(animations[0].current_id(), ANIM_WALK);

        game.apply_obstacle_slow(10.);
        controller.lock_control(true);
        controller.on_updating(1.);
        assert_eq!(
            (actor.position_x(), actor.position_z()),
            (slowed.x, slowed.z)
        );
        controller.lock_control(false);
        let session = Rc::new(RefCell::new(super::super::session::Pal4Session::new()));
        game.set_session(Rc::downgrade(&session));
        let camera_input = Rc::new(Cell::new(true));
        session.borrow().bind_camera_input(&camera_input);
        controller.on_updating(1.);
        assert_eq!(
            (actor.position_x(), actor.position_z()),
            (slowed.x, slowed.z)
        );
        camera_input.set(false);
        controller.on_updating(0.2);
        let resumed = actor.transform().borrow().position();
        assert!(((resumed.x - slowed.x).hypot(resumed.z - slowed.z) - 13.592).abs() < 1e-4);
        assert_eq!(animations[0].current_id(), ANIM_WALK);

        controller.on_updating(0.016);
        let normal = actor.transform().borrow().position();
        assert!(
            ((normal.x - resumed.x).hypot(normal.z - resumed.z)
                - FieldLocomotion::Run.player_speed() * 0.016)
                .abs()
                < 1e-4
        );
        assert_eq!(animations[0].current_id(), ANIM_RUN);
    }

    #[test]
    fn obstacle_slow_distinguishes_paused_and_zero_delta_scans() {
        let (_, _, _, game) = setup(0.);
        let game = game.inner::<Pal4GameContext>();
        game.apply_obstacle_slow(1.);
        assert!(game.scan_obstacle_slow(0.5));
        assert!(game.scan_obstacle_slow(f32::from_bits(0.5_f32.to_bits() - 1)));
        assert!(!game.scan_obstacle_slow(0.));

        game.apply_obstacle_slow(0.);
        game.set_field_tick_delta(false, 0.);
        assert!(game.scan_obstacle_slow(1.));
        game.set_field_tick_delta(true, 0.);
        assert!(!game.scan_obstacle_slow(1.));
    }

    #[test]
    fn airborne_probe_uses_a_same_tick_actor_placement() {
        use super::super::{game_context::MovementEvfKind, leap::LeapInput};

        let (controller, _, entities, game) = setup(0.);
        let game = game.inner::<Pal4GameContext>();
        game.set_player_local_centers([Some(Vec3::new(0., 100., 0.)); 4]);
        game.attach_movement_evf(
            0,
            MovementEvfKind::Barrier,
            vec![
                Vec3::new(0., 94., -10.),
                Vec3::new(0., 110., -10.),
                Vec3::new(0., 110., 10.),
                Vec3::new(0., 94., 10.),
            ],
            vec![0, 1, 2, 0, 2, 3],
        );
        let actor = &entities[0];
        actor.set_position(-100., 0., 0.);
        actor.update_world_transform(&radiance::math::Transform::new());
        let start = Vec3::new(-4., 0., 0.);
        actor.set_position(start.x, start.y, start.z);
        {
            let mut leap = game.leaps[0].borrow_mut();
            leap.override_enabled = true;
            let facing = Vec3::new(1., 0., 0.);
            leap.step(game, 0, start, facing, None, 0.05, LeapInput::Held, || {
                false
            });
            assert!(matches!(
                leap.step(
                    game,
                    0,
                    start,
                    facing,
                    None,
                    0.05,
                    LeapInput::Release,
                    || false
                ),
                LeapStep::Takeoff
            ));
        }

        controller.lock_control(false);
        controller.inner::<Pal4PartyController>().on_updating(0.05);
        assert_eq!(actor.position_x(), start.x);
        assert!((actor.position_y() - 13.28157).abs() < 0.0001);
    }

    #[test]
    fn native_party_controller_lock_idles_only_the_leader() {
        for leader in [0, 1, 2, 3, 4] {
            let (controller, animations, entities, game) = setup(0.);
            game.inner::<Pal4GameContext>().set_current_leader(leader);
            controller
                .inner::<Pal4PartyController>()
                .facing_seeded
                .set(true);
            controller.lock_control(true);
            assert!(
                !controller
                    .inner::<Pal4PartyController>()
                    .facing_seeded
                    .get()
            );
            for (index, animation) in animations.iter().enumerate() {
                assert_eq!(
                    animation.inner::<TestAnimation>().plays.get(),
                    u32::from(index == leader)
                );
            }
            controller
                .query_interface::<IComponent>()
                .unwrap()
                .on_updating(0.1);
            assert_eq!(entities[0].position_x(), 0.);
        }
    }

    #[test]
    fn native_party_controller_moves_only_the_active_leader() {
        let (controller, animations, entities, game) = setup(0.);
        game.inner::<Pal4GameContext>().set_current_leader(1);
        controller.lock_control(false);
        let component = controller.query_interface::<IComponent>().unwrap();
        component.on_updating(0.1);
        assert_eq!(entities[0].position_z(), 0.);
        assert!(entities[1].position_z() < 0.);
        assert_eq!(animations[1].current_id(), ANIM_RUN);
        assert_eq!(animations[0].current_id(), ANIM_RUN);
        controller.lock_control(true);
        assert_eq!(animations[1].current_id(), ANIM_IDLE);
        assert_eq!(animations[0].current_id(), ANIM_RUN);
    }

    #[test]
    fn selected_locomotion_starts_even_when_ground_rejects_the_step() {
        let (controller, animations, entities, _) = setup(29.);
        controller.lock_control(false);
        let component = controller.query_interface::<IComponent>().unwrap();
        let animation = &animations[0];
        animation.play_default();
        let entity = &entities[0];
        let position = || {
            (
                entity.position_x(),
                entity.position_y(),
                entity.position_z(),
            )
        };
        let from = position();

        component.on_updating(0.016);
        assert_eq!(position(), from);
        assert_eq!(animation.current_id(), ANIM_RUN);
        let plays = animation.inner::<TestAnimation>().plays.get();

        component.on_updating(0.016);
        assert_eq!(position(), from);
        assert_eq!(animation.inner::<TestAnimation>().plays.get(), plays);
    }

    #[test]
    fn movement_limits_rise_and_drop_by_leader_diameter() {
        for (height, leader, accepted) in [
            (18., 0, true),
            (18., 1, false),
            (29., 0, false),
            (-35., 0, true),
            (-35., 1, false),
            (-43., 0, false),
        ] {
            let (controller, _, entities, game) = setup(height);
            game.inner::<Pal4GameContext>().set_current_leader(leader);
            controller.lock_control(false);
            controller
                .query_interface::<IComponent>()
                .unwrap()
                .on_updating(0.1);
            assert_eq!(
                entities[leader].position_z() < 0.,
                accepted,
                "{height}/{leader}"
            );
            assert_eq!(
                entities[leader].position_y(),
                if accepted { height } else { 0. }
            );
        }
    }

    #[test]
    #[ignore = "requires original actor 101; set PAL4_ASSET_ROOT"]
    fn stock_field_animation_rate_tracks_the_actor_clock_and_handoffs() {
        use super::super::{object_blend::tests::eft_fixture_loader, session::Pal4Session};
        use radiance::{comdef::IArmatureComponent, components::mesh::armature::ArmatureComponent};

        let actors_path = std::path::PathBuf::from(std::env::var_os("PAL4_ASSET_ROOT").unwrap())
            .join("gamedata")
            .join("PALActor");
        let loader = eft_fixture_loader(
            mini_fs::MiniFs::new(false)
                .mount("/gamedata/PALActor", mini_fs::LocalFs::new(&actors_path)),
        );
        let scene = CoreScene::create();
        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
            RefCell::new(Input),
        ))));
        let (_, _, mut entities, game) = setup_with_input(scene.clone(), 0., input.clone());
        let host = game.inner::<Pal4GameContext>();
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        host.set_session(Rc::downgrade(&session));
        let cycle = || session.borrow().cycle_field_locomotion();

        let player = loader.load_actor("leader", "101", Some("C01")).unwrap();
        let anim = actor_animation_controller(&player).unwrap();
        let armature = player.get_component(IArmatureComponent::uuid()).unwrap();
        let clock = armature.inner::<ArmatureComponent>();
        host.bind_field_animation(0, &player);
        entities[0] = player.clone();
        let controller = Pal4PartyController::create(
            game.clone(),
            InputService::create(input.clone()),
            Rc::new(RefCell::new(entities)),
            None,
            wrap_scene_camera(scene.clone()),
            None,
        );
        let party = CoreEntity::create("party".into(), true);
        party.attach(player);
        party.add_component(
            IPal4ActorController::uuid(),
            controller.query_interface::<IComponent>().unwrap(),
        );
        scene.add_entity(party);
        scene.load();
        controller.lock_control(false);

        let assert_tick = |expected: f32| {
            let actual = clock.animation_tick();
            assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
        };
        input.borrow().press_down(Key::W);
        scene.update(0.05);
        assert_eq!(anim.current_id(), ANIM_RUN);
        assert_tick(0.);
        cycle(); // Fast
        scene.update(0.05);
        assert_tick(0.05);
        scene.update(0.05);
        assert_tick(0.12);
        cycle();
        cycle(); // Run, without an intervening actor tick in Walk
        scene.update(0.05);
        assert_tick(0.19);
        scene.update(0.05);
        assert_tick(0.24);

        cycle(); // Fast, writes 1.4
        scene.update(0.05);
        host.foot_visuals.borrow_mut().set_control_mode(1);
        cycle(); // Walk in the alternate handler: keeps 1.4 across clip changes
        scene.update(0.05);
        assert_eq!(anim.current_id(), ANIM_WALK);
        assert_tick(0.);
        scene.update(0.05);
        assert_tick(0.07);
        input.borrow().release(Key::W);
        scene.update(0.05);
        assert_eq!(anim.current_id(), ANIM_IDLE);
        scene.update(0.05);
        assert_tick(0.07);

        let real_anim = anim.inner::<super::super::actor::Pal4ActorAnimationController>();
        real_anim.play_script_action("C02", 0).unwrap();
        clock.on_updating(0.05);
        assert_tick(0.07);
        controller.lock_control(true); // Resets even though the configured mode is Walk.
        real_anim.play_script_action("C02", 0).unwrap();
        clock.on_updating(0.05);
        assert_tick(0.05);

        host.foot_visuals.borrow_mut().set_control_mode(0);
        host.set_field_gait_rate(0, FieldLocomotion::Fast);
        controller.lock_control(false);
        clock.on_updating(0.05);
        assert_tick(0.1);

        cycle();
        cycle(); // Fast
        host.leaps[0].borrow_mut().override_enabled = true;
        input.borrow().press_down(Key::W);
        input.borrow().press_down(Key::Space);
        scene.update(0.05);
        assert!(!host.leap_in_flight(0));
        input.borrow().release(Key::Space);
        scene.update(0.05);
        assert!(host.leap_in_flight(0));
        assert_tick(0.);
        scene.update(0.05);
        assert_tick(0.05);
    }

    #[test]
    fn hud_mode_speed_applies_on_first_stride_and_release_stops_immediately() {
        use crate::openpal4::{
            gameplay::{GameplayCatalog, LevelDefinition, RoleDefinition},
            menu_state::Pal4MenuState,
            session::Pal4Session,
        };

        let input = Rc::new(RefCell::new(SyntheticInputBridge::new(Rc::new(
            RefCell::new(Input),
        ))));
        input.borrow().press_down(Key::W);
        let (controller, animations, entities, game) =
            setup_with_input(CoreScene::create(), 0., input.clone());
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        let mut catalog = GameplayCatalog::default();
        for role in 0..4 {
            catalog.roles.insert(
                role,
                RoleDefinition {
                    id: role as i32 + 1001,
                    name: String::new(),
                    model: String::new(),
                    physical_atk_target: 0,
                    physical_atk_range: 0,
                    stats: Default::default(),
                },
            );
            catalog.levels.insert(
                (role, 1),
                LevelDefinition {
                    experience: 54,
                    stats: Default::default(),
                },
            );
        }
        session
            .borrow_mut()
            .install_catalog(Rc::new(catalog))
            .unwrap();
        session.borrow_mut().state_mut().set_camera_auto_seek(false);
        game.inner::<Pal4GameContext>()
            .set_session(Rc::downgrade(&session));
        let menu = Pal4MenuState::create(session);
        menu.inner::<Pal4MenuState>().set_available(true);
        let component = controller.query_interface::<IComponent>().unwrap();

        controller.lock_control(false);
        let dt = 0.016;
        for (speed, clip) in [
            (169.9, ANIM_RUN),
            (254.85, ANIM_RUN),
            (67.96, ANIM_WALK),
            (169.9, ANIM_RUN),
        ] {
            let before = entities[0].position_z();
            component.on_updating(dt);
            let traveled = before - entities[0].position_z();
            assert!(
                (traveled - speed * dt).abs() < 0.001,
                "speed {speed}, traveled {traveled}"
            );
            assert_eq!(animations[0].current_id(), clip);
            menu.cycle_field_locomotion();
        }
        input.borrow().release(Key::W);
        let stopped = entities[0].position_z();
        component.on_updating(dt);
        assert_eq!(entities[0].position_z(), stopped);
        assert_eq!(animations[0].current_id(), ANIM_IDLE);
    }
}
