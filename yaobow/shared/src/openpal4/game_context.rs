//! Host-implemented `IPal4GameContext`.
//!
//! Shares the active leader, field navigation, camera-follow state and scene
//! event dispatch with the party controller.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use crosscom::ComRc;
use radiance::comdef::IScene;
use radiance::components::collision::CollisionWorldComponent;
use radiance::math::Vec3;
use radiance::scene::ISceneExt;

use super::comdef::{IPal4GameContext, IPal4GameContextImpl};
use super::platforms::{GROUND_HANDOFF_HEIGHT, PlatformRide, ground_hit};

pub struct Pal4GameContext {
    current_leader: Rc<Cell<usize>>,
    session: RefCell<Weak<RefCell<super::session::Pal4Session>>>,
    /// The scene whose collision world owns the EVF segment triggers.
    /// `check_event_triggers` drives the world's evaluation; the result
    /// is read back via `Pal4Scene::test_event_triggers`.
    scene: ComRc<IScene>,
    player_diameters: Cell<[f32; 4]>,
    platform_rider: Rc<RefCell<Option<PlatformRide>>>,
}

ComObject_Pal4GameContext!(super::Pal4GameContext);

impl Pal4GameContext {
    pub fn create(scene: ComRc<IScene>) -> ComRc<IPal4GameContext> {
        ComRc::from_object(Self {
            current_leader: Rc::new(Cell::new(0)),
            session: RefCell::new(Weak::new()),
            scene,
            player_diameters: Cell::new([0.; 4]),
            platform_rider: Rc::new(RefCell::new(None)),
        })
    }

    pub(super) fn set_player_diameters(&self, diameters: [f32; 4]) {
        self.player_diameters.set(diameters);
    }

    pub(super) fn player_diameters(&self) -> [f32; 4] {
        self.player_diameters.get()
    }

    pub(super) fn platform_rider(&self) -> Rc<RefCell<Option<PlatformRide>>> {
        self.platform_rider.clone()
    }

    pub(super) fn movement_ground(&self, leader: usize, point: Vec3) -> Option<f32> {
        let diameter = self.player_diameters.get()[leader];
        if !diameter.is_finite() || diameter <= 0. {
            return None;
        }
        let world = self.scene.collision_world();
        // The movement path at 0x427553 uses separate rise and drop ranges
        // derived from the actor diameter, not the floating boarding window.
        let support = ground_hit(
            world.inner::<CollisionWorldComponent>(),
            point,
            0.35 * diameter,
            0.53 * diameter,
        )?;
        let riding = self
            .platform_rider
            .borrow()
            .as_ref()
            .is_some_and(|ride| ride.belongs_to(leader));
        if riding != support.platform.is_some()
            && (support.height - point.y).abs() > GROUND_HANDOFF_HEIGHT
        {
            return None;
        }
        Some(support.height)
    }

    /// Engine-side setter for the active party leader. Called by
    /// `Pal4VmContext::set_leader`. Script reads via
    /// `IPal4GameContext::current_leader()`.
    pub fn set_current_leader(&self, leader: usize) {
        self.current_leader.set(leader);
    }

    pub(crate) fn leader_index(&self) -> Rc<Cell<usize>> {
        self.current_leader.clone()
    }

    pub fn set_session(&self, session: Weak<RefCell<super::session::Pal4Session>>) {
        *self.session.borrow_mut() = session;
    }

    fn camera_orbit(&self) -> [f32; 3] {
        self.session
            .borrow()
            .upgrade()
            .map(|session| session.borrow().state().camera_orbit())
            .unwrap_or_else(super::states::persistent_state::default_camera_orbit)
    }
}

impl IPal4GameContextImpl for Pal4GameContext {
    fn camera_orbit_rotation(&self) -> f32 {
        self.camera_orbit()[0]
    }

    fn camera_orbit_height(&self) -> f32 {
        self.camera_orbit()[1]
    }

    fn camera_orbit_distance(&self) -> f32 {
        self.camera_orbit()[2]
    }

    fn set_camera_orbit(&self, rotation: f32, height: f32, distance: f32) {
        if let Some(session) = self.session.borrow().upgrade() {
            session
                .borrow_mut()
                .state_mut()
                .set_camera_orbit(rotation, height, distance);
        }
    }

    fn camera_follow_enabled(&self) -> bool {
        self.session.borrow().upgrade().map_or(true, |session| {
            session
                .borrow()
                .state()
                .camera_follows_player(self.current_leader.get())
        })
    }

    fn camera_collide_enabled(&self) -> bool {
        self.session
            .borrow()
            .upgrade()
            .map_or(true, |session| session.borrow().camera_collide_enabled())
    }

    fn set_camera_target(&self, x: f32, y: f32, z: f32) {
        if let Some(session) = self.session.borrow().upgrade() {
            let mut session = session.borrow_mut();
            let target = Vec3::new(x, y, z);
            if let Some(height) = session
                .state()
                .camera_quake()
                .and_then(|quake| quake.active_height())
            {
                super::camera_quake::apply_height(
                    self.scene.camera_mut().transform_mut(),
                    session.state_mut(),
                    target,
                    height,
                );
            } else {
                session.state_mut().set_camera_target(Some(target));
            }
        }
    }

    fn rotate_fixed_camera_yaw(&self, delta_degrees: f32) {
        use std::f32::consts::{FRAC_PI_4, SQRT_2, TAU};
        if !delta_degrees.is_finite() || delta_degrees == 0. {
            return;
        }
        let Some(session) = self.session.borrow().upgrade() else {
            return;
        };
        let mut session = session.borrow_mut();
        if session.player_input_blocked()
            || session.state().player_locked()
            || session
                .state()
                .camera_follows_player(self.current_leader.get())
        {
            return;
        }
        let Some(target) = session.state().camera_target() else {
            return;
        };
        let mut camera = self.scene.camera_mut();
        let transform = camera.transform_mut();
        if !super::vm_context::camera_faces_target(transform, target) {
            return;
        }
        let offset = Vec3::sub(&transform.position(), &target);
        let horizontal = offset.x.hypot(offset.z);
        if !horizontal.is_finite() || horizontal <= radiance::math::Transform::EPS {
            return;
        }
        let (sin, cos) = delta_degrees.to_radians().sin_cos();
        let rotated = Vec3::new(
            cos * offset.x + sin * offset.z,
            offset.y,
            -sin * offset.x + cos * offset.z,
        );
        transform
            .set_position(&Vec3::new(
                target.x + rotated.x,
                target.y + rotated.y,
                target.z + rotated.z,
            ))
            .look_at(&target);
        session.state_mut().set_camera_orbit(
            (rotated.x.atan2(rotated.z) - FRAC_PI_4).rem_euclid(TAU),
            rotated.y,
            horizontal / SQRT_2,
        );
    }

    fn menu_input_blocked(&self) -> bool {
        self.session
            .borrow()
            .upgrade()
            .is_some_and(|session| session.borrow().player_input_blocked())
    }

    fn current_leader(&self) -> std::os::raw::c_int {
        self.current_leader.get() as i32
    }

    fn check_event_triggers(&self, ox: f32, oy: f32, oz: f32, mx: f32, my: f32, mz: f32) {
        let origin = Vec3::new(ox, oy, oz);
        let end = Vec3::new(ox + mx, oy + my, oz + mz);
        self.scene
            .collision_world()
            .inner::<CollisionWorldComponent>()
            .evaluate_segment_triggers(&origin, &end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openpal4::session::Pal4Session;
    use radiance::scene::CoreScene;
    use std::rc::Rc;

    #[test]
    fn camera_orbit_bridge_shares_preset_and_controller_adjustments() {
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        let context = Pal4GameContext::create(CoreScene::create());
        context
            .inner::<Pal4GameContext>()
            .set_session(Rc::downgrade(&session));
        session.borrow_mut().state_mut().set_camera_mode(5);
        let expected = session.borrow().state().camera_orbit();
        assert_eq!(context.camera_orbit_rotation(), expected[0]);
        assert_eq!(context.camera_orbit_height(), expected[1]);
        assert_eq!(context.camera_orbit_distance(), expected[2]);
        context.set_camera_orbit(0.8, 35., 200.);
        assert_eq!(session.borrow().state().camera_orbit(), [0.8, 35., 200.]);
        let replacement = Pal4GameContext::create(CoreScene::create());
        replacement
            .inner::<Pal4GameContext>()
            .set_session(Rc::downgrade(&session));
        assert_eq!(replacement.camera_orbit_rotation(), 0.8);
        assert_eq!(replacement.camera_orbit_height(), 35.);
        context.set_camera_orbit(f32::NAN, 0., 0.);
        assert_eq!(replacement.camera_orbit_distance(), 200.);
    }

    #[test]
    fn fixed_camera_yaw_preserves_known_pivot_and_current_pose_across_save() {
        use radiance::math::Transform;
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        let scene = CoreScene::create();
        let context = Pal4GameContext::create(scene.clone());
        context
            .inner::<Pal4GameContext>()
            .set_session(Rc::downgrade(&session));
        let target = Vec3::new(10., 20., 30.);
        scene
            .camera_mut()
            .transform_mut()
            .set_position(&Vec3::new(110., 70., 30.))
            .look_at(&target);
        {
            let mut session = session.borrow_mut();
            session.state_mut().set_player_locked(false);
            session.state_mut().set_camera_auto_seek(false);
            session.state_mut().set_camera_mode(5);
        }
        context.set_camera_target(target.x, target.y, target.z);
        context.rotate_fixed_camera_yaw(90.);
        let transform = scene.camera().transform().clone();
        assert!(Vec3::sub(&transform.position(), &Vec3::new(10., 70., -70.)).norm() < 0.001);
        assert!(super::super::vm_context::camera_faces_target(
            &transform, target
        ));
        let orbit = session.borrow().state().camera_orbit();
        assert!((orbit[1] - 50.).abs() < 0.001);
        assert!((orbit[2] - 100. / std::f32::consts::SQRT_2).abs() < 0.001);
        assert!(!context.camera_follow_enabled());
        assert_eq!(session.borrow().state().camera_mode(), Some(5));

        session
            .borrow_mut()
            .state_mut()
            .set_camera(Some(transform.clone()));
        let saved = serde_json::to_string(session.borrow().state()).unwrap();
        let state = serde_json::from_str(&saved).unwrap();
        let snapshot = session.borrow_mut().restore_saved_state(state);
        assert!(Vec3::sub(&snapshot.camera_target.unwrap(), &target).norm() < Transform::EPS);
        let replacement_scene = CoreScene::create();
        replacement_scene
            .camera_mut()
            .transform_mut()
            .set_matrix(*snapshot.camera.unwrap().matrix());
        let replacement = Pal4GameContext::create(replacement_scene.clone());
        replacement
            .inner::<Pal4GameContext>()
            .set_session(Rc::downgrade(&session));
        replacement.rotate_fixed_camera_yaw(-90.);
        assert!(
            Vec3::sub(
                &replacement_scene.camera().transform().position(),
                &Vec3::new(110., 70., 30.)
            )
            .norm()
                < 0.001
        );
    }

    #[test]
    fn fixed_camera_yaw_rejects_unknown_rolled_and_input_owned_views() {
        use radiance::math::Transform;
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        let scene = CoreScene::create();
        let context = Pal4GameContext::create(scene.clone());
        context
            .inner::<Pal4GameContext>()
            .set_session(Rc::downgrade(&session));
        let target = Vec3::new(10., 20., 30.);
        let mut initial = Transform::new();
        initial
            .set_position(&Vec3::new(110., 70., 30.))
            .look_at(&target);
        let input = Rc::new(Cell::new(false));
        session.borrow().bind_camera_input(&input);
        for case in 0..8 {
            scene
                .camera_mut()
                .transform_mut()
                .set_matrix(*initial.matrix());
            {
                let mut session = session.borrow_mut();
                session.state_mut().set_player_locked(case == 3);
                session.state_mut().set_camera_auto_seek(case == 4);
                session.state_mut().set_camera_target(Some(target));
                if case == 5 {
                    session.set_dialog_open(true);
                }
                if case == 0 {
                    session.state_mut().set_camera_target(None);
                } else if case == 1 {
                    session
                        .state_mut()
                        .set_camera_target(Some(Vec3::new(1., 2., 3.)));
                }
            }
            if case == 2 {
                scene
                    .camera_mut()
                    .transform_mut()
                    .rotate_axis_angle_local(&Vec3::new(0., 0., 1.), 0.3);
            }
            input.set(case == 6);
            let before = *scene.camera().transform().matrix();
            let orbit = session.borrow().state().camera_orbit();
            context.rotate_fixed_camera_yaw(if case == 7 { f32::NAN } else { 20. });
            let after = *scene.camera().transform().matrix();
            assert!(
                (0..4).all(|row| (0..4).all(|column| before[row][column] == after[row][column])),
                "{case}"
            );
            assert_eq!(session.borrow().state().camera_orbit(), orbit, "{case}");
            if case == 5 {
                session.borrow().set_dialog_open(false);
                session.borrow().advance_menu_input_frame();
                session.borrow().advance_menu_input_frame();
            }
        }
        input.set(false);
        context.set_camera_target(f32::NAN, 1., 2.);
        assert!(
            Vec3::sub(&session.borrow().state().camera_target().unwrap(), &target).norm()
                < Transform::EPS
        );
    }

    #[test]
    fn camera_follow_reads_bound_session_for_the_selected_controller_player() {
        let session = Rc::new(RefCell::new(Pal4Session::new()));
        let context = Pal4GameContext::create(CoreScene::create());
        let host = context.inner::<Pal4GameContext>();
        host.set_session(Rc::downgrade(&session));
        session.borrow_mut().state_mut().set_camera_auto_seek(false);
        assert!(!context.camera_follow_enabled());
        assert!(!context.menu_input_blocked());
        session.borrow_mut().state_mut().set_leader(2);
        session.borrow_mut().state_mut().set_camera_auto_seek(true);
        assert!(!context.camera_follow_enabled());
        host.set_current_leader(2);
        assert!(context.camera_follow_enabled());
        host.set_current_leader(1);
        assert!(!context.camera_follow_enabled());
        assert!(!context.menu_input_blocked());
    }
}
