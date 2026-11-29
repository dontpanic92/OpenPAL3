//! Host-implemented `IPal4GameContext`.
//!
//! Replaces the fat `IPal4ActorControllerContext`. Carries only the
//! truly PAL4-specific surface the scripted actor controller needs:
//! the party-leader index, per-player camera following and per-scene event-trigger
//! dispatch. Every other concern (input, raycast, camera, leader
//! entity, animation) flows in through generic scriptable engine
//! protos at controller-construction time, not through this object.

use std::{
    cell::{Cell, RefCell},
    rc::Weak,
};

use crosscom::ComRc;
use radiance::comdef::IScene;
use radiance::components::collision::CollisionWorldComponent;
use radiance::math::Vec3;
use radiance::scene::ISceneExt;

use super::comdef::{IPal4GameContext, IPal4GameContextImpl};

pub struct Pal4GameContext {
    current_leader: Cell<usize>,
    session: RefCell<Weak<RefCell<super::session::Pal4Session>>>,
    /// The scene whose collision world owns the EVF segment triggers.
    /// `check_event_triggers` drives the world's evaluation; the result
    /// is read back via `Pal4Scene::test_event_triggers`.
    scene: ComRc<IScene>,
}

ComObject_Pal4GameContext!(super::Pal4GameContext);

impl Pal4GameContext {
    pub fn create(scene: ComRc<IScene>) -> ComRc<IPal4GameContext> {
        ComRc::from_object(Self {
            current_leader: Cell::new(0),
            session: RefCell::new(Weak::new()),
            scene,
        })
    }

    /// Engine-side setter for the active party leader. Called by
    /// `Pal4VmContext::set_leader`. Script reads via
    /// `IPal4GameContext::current_leader()`.
    pub fn set_current_leader(&self, leader: usize) {
        self.current_leader.set(leader);
    }

    pub fn set_session(&self, session: Weak<RefCell<super::session::Pal4Session>>) {
        *self.session.borrow_mut() = session;
    }
}

impl IPal4GameContextImpl for Pal4GameContext {
    fn camera_follow_enabled(&self) -> bool {
        self.session.borrow().upgrade().map_or(true, |session| {
            session
                .borrow()
                .state()
                .camera_follows_player(self.current_leader.get())
        })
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
