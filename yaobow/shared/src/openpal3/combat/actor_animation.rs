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
        let playback_id = component.playback_id();
        let name = role.active_animation_name();
        let role_playback_id = role.playback_id();
        Ok(Self {
            controller,
            mesh,
            name,
            playback_id,
            role_playback_id,
        })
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
        if mesh.playback_id() == self.playback_id {
            mesh.set_capture_animation_events(false);
        }
    }
}
