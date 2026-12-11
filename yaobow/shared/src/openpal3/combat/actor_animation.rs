use crosscom::ComRc;
use radiance::{
    comdef::IAnimatedMeshComponent,
    components::mesh::{AnimatedMeshComponent, MorphAnimationState, event::AnimationEvent},
};

use crate::openpal3::{
    comdef::IRoleController,
    scene::{RoleAnimationRepeatMode, RoleController},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActorAnimationError {
    Inactive,
    AutomaticIdle,
    MissingAnimation,
    Invalidated,
    EventQueueOverflow,
}

pub struct ActorAnimationStep {
    pub events: Vec<AnimationEvent>,
    pub finished: bool,
}

pub struct ActorAnimation {
    controller: ComRc<IRoleController>,
    mesh: ComRc<IAnimatedMeshComponent>,
    name: String,
    playback_id: u64,
    role_playback_id: u64,
    owns_capture: bool,
}

impl ActorAnimation {
    pub fn start(
        controller: ComRc<IRoleController>,
        name: &str,
    ) -> Result<Self, ActorAnimationError> {
        Self::start_with_mode(controller, name, RoleAnimationRepeatMode::Repeat(1))
    }

    pub fn start_loop(
        controller: ComRc<IRoleController>,
        name: &str,
    ) -> Result<Self, ActorAnimationError> {
        Self::start_with_mode(controller, name, RoleAnimationRepeatMode::Loop)
    }

    fn start_with_mode(
        controller: ComRc<IRoleController>,
        name: &str,
        mode: RoleAnimationRepeatMode,
    ) -> Result<Self, ActorAnimationError> {
        let role = controller.inner::<RoleController>();
        if !role.is_active() {
            return Err(ActorAnimationError::Inactive);
        }
        // The battle host owns return/death/casting transitions, not the
        // adventure controller's automatic return to its idle clip.
        if role.auto_play_idle() {
            return Err(ActorAnimationError::AutomaticIdle);
        }
        if !role.try_play_anim(name, mode) {
            return Err(ActorAnimationError::MissingAnimation);
        }
        let mesh = role.active_animation();
        let component = mesh.inner::<AnimatedMeshComponent>();
        component.set_capture_animation_events(true);
        Ok(Self::bind(controller, mesh))
    }

    pub(super) fn rewind_current(
        controller: ComRc<IRoleController>,
    ) -> Result<Self, ActorAnimationError> {
        let role = controller.inner::<RoleController>();
        if !role.is_active() {
            return Err(ActorAnimationError::Inactive);
        }
        if role.auto_play_idle() {
            return Err(ActorAnimationError::AutomaticIdle);
        }
        let mesh = role.active_animation();
        let component = mesh.inner::<AnimatedMeshComponent>();
        if !component.capturing_animation_events() {
            return Self::start(controller.clone(), &role.active_animation_name());
        }
        // The native actor consumes one envelope before callback initialization;
        // rewinding its selected action does not flush the remaining queue.
        component.pop_animation_event();
        role.replay_anim_preserving_events();
        Ok(Self::bind(controller, mesh))
    }

    fn bind(controller: ComRc<IRoleController>, mesh: ComRc<IAnimatedMeshComponent>) -> Self {
        let role = controller.inner::<RoleController>();
        let component = mesh.inner::<AnimatedMeshComponent>();
        let playback_id = component.playback_id();
        let name = role.active_animation_name();
        let role_playback_id = role.playback_id();
        Self {
            controller,
            mesh,
            name,
            playback_id,
            role_playback_id,
            owns_capture: true,
        }
    }

    pub(super) fn relinquish_capture(&mut self) {
        let role = self.controller.inner::<RoleController>();
        if role.playback_id() == self.role_playback_id
            && self.mesh.inner::<AnimatedMeshComponent>().playback_id() == self.playback_id
        {
            self.owns_capture = false;
        }
    }

    pub fn poll(&mut self) -> Result<ActorAnimationStep, ActorAnimationError> {
        let role = self.controller.inner::<RoleController>();
        let mesh = self.mesh.inner::<AnimatedMeshComponent>();
        if !role.is_active()
            || role.playback_id() != self.role_playback_id
            || role.active_animation_name() != self.name
            || mesh.playback_id() != self.playback_id
        {
            return Err(ActorAnimationError::Invalidated);
        }
        // Dropped envelopes cannot safely use the synthetic completion fallback.
        if mesh.animation_events_overflowed() {
            return Err(ActorAnimationError::EventQueueOverflow);
        }
        // Native 0x509afc pops one envelope, not every marker captured this frame.
        let event = mesh.pop_animation_event();
        let finished = match &event {
            Some(event) => event.name == "over",
            None => mesh.morph_animation_state() == MorphAnimationState::Finished,
        };
        Ok(ActorAnimationStep {
            events: event.into_iter().collect(),
            finished,
        })
    }
}

impl Drop for ActorAnimation {
    fn drop(&mut self) {
        let mesh = self.mesh.inner::<AnimatedMeshComponent>();
        if self.owns_capture && mesh.playback_id() == self.playback_id {
            mesh.set_capture_animation_events(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GameType, openpal3::scene::role_action_fixture_for_game};
    use radiance::{
        comdef::{IComponent, IComponentImpl},
        scene::CoreEntity,
    };

    #[test]
    fn reaction_rewind_retains_the_tail_rearms_markers_and_invalidates_the_old_binding() {
        for game in [GameType::PAL3, GameType::PAL3A] {
            let (role, mesh) =
                role_action_fixture_for_game(CoreEntity::create("rewind".into(), true), game);
            let mut old = ActorAnimation::start(role.clone(), "attack").unwrap();
            let component = mesh.inner::<AnimatedMeshComponent>();
            component.on_updating(0.5);
            component.on_updating(0.5);
            let mut current = ActorAnimation::rewind_current(role).unwrap();
            assert!(matches!(old.poll(), Err(ActorAnimationError::Invalidated)));
            drop(old);
            assert_eq!(current.poll().unwrap().events[0].name, "work1");
            assert!(current.poll().unwrap().events.is_empty());
            component.on_updating(0.5);
            component.on_updating(0.5);
            for name in ["work", "work1"] {
                assert_eq!(current.poll().unwrap().events[0].name, name);
            }
        }
    }

    #[test]
    fn reaction_rewind_keeps_overflow_latched_until_explicit_playback_restart() {
        for game in [GameType::PAL3, GameType::PAL3A] {
            let (role, mesh) =
                role_action_fixture_for_game(CoreEntity::create("rewind".into(), true), game);
            let old = ActorAnimation::start(role.clone(), "attack").unwrap();
            let component = mesh.inner::<AnimatedMeshComponent>();
            component.set_animation_event_capacity(7);
            component.set_animation_events(
                (0..8)
                    .map(|_| AnimationEvent::new("work".into(), 0.25))
                    .collect(),
            );
            component.on_updating(0.5);
            component.on_updating(0.5);
            let mut current = ActorAnimation::rewind_current(role.clone()).unwrap();
            drop(old);
            assert!(matches!(
                current.poll(),
                Err(ActorAnimationError::EventQueueOverflow)
            ));
            assert_eq!(component.take_animation_events().len(), 6);
            assert!(matches!(
                current.poll(),
                Err(ActorAnimationError::EventQueueOverflow)
            ));
            let mut restarted = ActorAnimation::start(role, "attack").unwrap();
            drop(current);
            assert!(restarted.poll().unwrap().events.is_empty());
        }
    }

    #[test]
    fn cancelled_group_handoff_preserves_the_model_queue_and_its_overflow_latch() {
        for game in [GameType::PAL3, GameType::PAL3A] {
            for overflow in [false, true] {
                let (role, mesh) =
                    role_action_fixture_for_game(CoreEntity::create("handoff".into(), true), game);
                let mut old = ActorAnimation::start(role.clone(), "attack").unwrap();
                let component = mesh.inner::<AnimatedMeshComponent>();
                component.set_animation_event_capacity(7);
                component.set_animation_events(
                    (0..if overflow { 8 } else { 2 })
                        .map(|_| AnimationEvent::new("over".into(), 0.25))
                        .collect(),
                );
                component.on_updating(0.5);
                component.on_updating(0.5);
                old.relinquish_capture();
                drop(old);
                let mut current = ActorAnimation::rewind_current(role.clone()).unwrap();
                if overflow {
                    assert!(matches!(
                        current.poll(),
                        Err(ActorAnimationError::EventQueueOverflow)
                    ));
                    assert_eq!(component.take_animation_events().len(), 6);
                } else {
                    let step = current.poll().unwrap();
                    assert!(step.finished);
                    assert_eq!(step.events[0].name, "over");
                }
                let mut restarted = ActorAnimation::start(role, "attack").unwrap();
                drop(current);
                assert!(restarted.poll().unwrap().events.is_empty());
            }
        }
    }

    #[test]
    fn unloaded_rewound_owner_cannot_deliver_retained_events_or_rewind_again() {
        for game in [GameType::PAL3, GameType::PAL3A] {
            let entity = CoreEntity::create("unloaded-rewind".into(), true);
            let (role, mesh) = role_action_fixture_for_game(entity.clone(), game);
            entity.add_component(
                IRoleController::uuid(),
                role.query_interface::<IComponent>().unwrap(),
            );
            entity.load();
            let old = ActorAnimation::start(role.clone(), "attack").unwrap();
            let component = mesh.inner::<AnimatedMeshComponent>();
            component.on_updating(0.5);
            component.on_updating(0.5);
            let mut current = ActorAnimation::rewind_current(role.clone()).unwrap();
            drop(old);
            entity.unload();
            assert!(matches!(
                current.poll(),
                Err(ActorAnimationError::Invalidated)
            ));
            assert!(matches!(
                ActorAnimation::rewind_current(role),
                Err(ActorAnimationError::Inactive)
            ));
        }
    }
}
