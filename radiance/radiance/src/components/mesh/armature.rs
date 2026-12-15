use std::cell::RefCell;

use crosscom::ComRc;

use crate::{
    comdef::{
        IAnimationEventObserver, IArmatureComponentImpl, IComponentImpl, IEntity, IEntityExt,
        IHAnimBoneComponent,
    },
    math::Transform,
};

use super::{
    event::{AnimationEvent, AnimationEventManager},
    hanim_bone::IHAnimBoneComponentExt,
    skinned_mesh::{AnimKeyFrame, AnimationState},
};

pub struct ArmatureComponent {
    // Held so the armature owns a refcount on the entity it's attached to;
    // dropping this field would change the entity's ownership graph.
    #[allow(dead_code)]
    entity: ComRc<IEntity>,
    root_bone: ComRc<IEntity>,
    bones: Vec<ComRc<IEntity>>,
    animation_state: RefCell<AnimationState>,
    animation_length: RefCell<f32>,
    animation_looping: RefCell<bool>,
    /// When set (and not looping), the clip plays once and then *holds*
    /// on its final keyframe instead of stopping and snapping back to
    /// the start. Used by PAL4 ACTION props with a finite `play-times`
    /// and `holding-end == 1`. Default `false` preserves the actor
    /// one-shot behaviour (stop + reset).
    animation_hold_end: RefCell<bool>,
    /// When set, the armature's `bones` are ordinary scene-graph *frame*
    /// entities (each carrying an [`HAnimBoneComponent`]) rather than a
    /// detached skinning skeleton. The engine already ticks those
    /// components and propagates their world transforms, so `on_updating`
    /// must NOT call `root_bone.update` / `update_world_transform`
    /// (that would double-advance the clock and clobber placement with
    /// an identity parent). The armature then only owns the shared
    /// timeline: loop-resetting every bone in phase, or holding on the
    /// final keyframe. Used by rigid, frame-hierarchy-animated PAL4
    /// props (doors, levers, tip markers). Default `false` is the
    /// skinned-actor path.
    frame_driven: bool,
    /// Optional `(detached_bone, scene_frame)` pairs mirrored each tick so
    /// rigid unskinned atomics attached to HAnim bone frames (e.g. weapons)
    /// follow the animated skeleton.
    frame_mirrors: RefCell<Vec<(ComRc<IEntity>, ComRc<IEntity>)>>,
    animation_tick: RefCell<f32>,
    event_manager: RefCell<AnimationEventManager>,
}

ComObject_ArmatureComponent!(super::ArmatureComponent);

impl ArmatureComponent {
    pub fn new(
        entity: ComRc<IEntity>,
        root_bone: ComRc<IEntity>,
        bones: Vec<ComRc<IEntity>>,
    ) -> Self {
        root_bone.update_world_transform(&Transform::new());
        Self {
            entity,
            root_bone,
            bones,
            animation_state: RefCell::new(AnimationState::NoAnimation),
            animation_length: RefCell::new(0.),
            animation_looping: RefCell::new(false),
            animation_hold_end: RefCell::new(false),
            frame_driven: false,
            frame_mirrors: RefCell::new(Vec::new()),
            animation_tick: RefCell::new(0.),
            event_manager: RefCell::new(AnimationEventManager::new()),
        }
    }

    /// Construct a *frame-driven* armature: `bones` are scene-graph frame
    /// entities (each with an [`HAnimBoneComponent`]) animated in place by
    /// the engine. The armature only coordinates the shared timeline
    /// (loop reset / hold). `root_bone` is unused in this mode; the
    /// owning entity is passed for it purely to satisfy the field.
    /// See [`ArmatureComponent::frame_driven`].
    pub fn new_frame_driven(entity: ComRc<IEntity>, bones: Vec<ComRc<IEntity>>) -> Self {
        Self {
            entity: entity.clone(),
            root_bone: entity,
            bones,
            animation_state: RefCell::new(AnimationState::NoAnimation),
            animation_length: RefCell::new(0.),
            animation_looping: RefCell::new(false),
            animation_hold_end: RefCell::new(false),
            frame_driven: true,
            frame_mirrors: RefCell::new(Vec::new()),
            animation_tick: RefCell::new(0.),
            event_manager: RefCell::new(AnimationEventManager::new()),
        }
    }

    fn reset_animation_state(&self) {
        self.event_manager.borrow_mut().reset();
        self.animation_tick.replace(0.);

        // TODO: create a bone type to replace the whole IEntity stuff
        for b in &self.bones {
            b.get_component(IHAnimBoneComponent::uuid())
                .unwrap()
                .query_interface::<IHAnimBoneComponent>()
                .unwrap()
                .reset_timestamp();
        }
    }
}

impl IArmatureComponentImpl for ArmatureComponent {
    fn clear_animation(&self) {
        self.animation_state.replace(AnimationState::NoAnimation);
        for b in &self.bones {
            b.get_component(IHAnimBoneComponent::uuid())
                .unwrap()
                .query_interface::<IHAnimBoneComponent>()
                .unwrap()
                .set_keyframes(vec![]);
        }
    }

    fn set_looping(&self, looping: bool) {
        self.animation_looping.replace(looping);
    }

    fn add_animation_event_observer(&self, observer: ComRc<IAnimationEventObserver>) {
        self.event_manager.borrow_mut().add_observer(observer);
    }

    fn play(&self) {
        self.animation_state.replace(AnimationState::Playing);
    }

    fn pause(&self) {
        self.animation_state.replace(AnimationState::Paused);
    }

    fn stop(&self) {
        self.animation_state.replace(AnimationState::Stopped);
        self.reset_animation_state();
    }
}

impl ArmatureComponent {
    /// Inherent counterpart to the formerly-IDL `set_animation`.
    pub fn set_animation(&self, keyframes: Vec<Vec<AnimKeyFrame>>, events: Vec<AnimationEvent>) {
        if keyframes.len() != self.bones.len() {
            log::debug!(
                "ArmatureComponent::set_animation: track/bone count mismatch (tracks={}, bones={}); \
                 trailing bones keep their previous pose",
                keyframes.len(),
                self.bones.len(),
            );
        }
        let mut animation_length = 0.;
        for (bone, kf) in self.bones.iter().zip(keyframes) {
            let kf_animation_length = kf.last().map(|f| f.timestamp).unwrap_or(0.);
            if kf_animation_length > animation_length {
                animation_length = kf_animation_length;
            }

            bone.get_component(IHAnimBoneComponent::uuid())
                .unwrap()
                .query_interface::<IHAnimBoneComponent>()
                .unwrap()
                .set_keyframes(kf);
        }

        // Restart the clock for the new clip. Without this, every bone keeps
        // the `last_time` left over from the previous animation, so the first
        // rendered frame samples the freshly-installed keyframes at a stale
        // (often end-of-clip) time and the whole model snaps to a wrong pose
        // for one frame before the clock advances/loops back to the start.
        self.animation_tick.replace(0.);
        for b in &self.bones {
            b.get_component(IHAnimBoneComponent::uuid())
                .unwrap()
                .query_interface::<IHAnimBoneComponent>()
                .unwrap()
                .reset_timestamp();
        }

        self.animation_state.replace(AnimationState::Playing);
        self.animation_length.replace(animation_length);
        self.event_manager.borrow_mut().set_events(events);
    }

    /// Inherent setter for the hold-on-final-keyframe flag. See
    /// [`ArmatureComponent::animation_hold_end`]. Kept inherent (not on
    /// the COM interface) so it doesn't force an IDL regen; PAL4 object
    /// staging reaches it through [`IArmatureComponentExt`].
    pub fn set_hold_end(&self, hold_end: bool) {
        self.animation_hold_end.replace(hold_end);
    }

    /// Inherent counterpart to the formerly-IDL `animation_state`.
    pub fn animation_state(&self) -> AnimationState {
        *self.animation_state.borrow()
    }

    /// Debug accessor: current playback position.
    pub fn animation_tick(&self) -> f32 {
        *self.animation_tick.borrow()
    }

    /// Debug accessor: total length of the loaded animation in seconds.
    pub fn animation_length(&self) -> f32 {
        *self.animation_length.borrow()
    }

    /// Whether the armature is currently configured to restart the
    /// animation when its tick exceeds `animation_length` (the
    /// alternative is to `stop()`). The flag is set by
    /// [`Self::set_looping`] and consulted by [`Self::on_updating`].
    /// Exposed so script-side controllers can avoid waiting for a
    /// looping animation to "finish" — by definition it never will.
    pub fn animation_looping(&self) -> bool {
        *self.animation_looping.borrow()
    }

    /// Inherent counterpart to the formerly-IDL `bones`.
    pub fn bones(&self) -> Vec<ComRc<IEntity>> {
        self.bones.clone()
    }

    pub fn set_frame_mirrors(&self, mirrors: Vec<(ComRc<IEntity>, ComRc<IEntity>)>) {
        self.frame_mirrors.replace(mirrors);
    }
}

/// Extension trait exposing `ArmatureComponent`'s formerly-IDL
/// accessors on a `ComRc<IArmatureComponent>` handle.
pub trait IArmatureComponentExt {
    fn set_animation(&self, keyframes: Vec<Vec<AnimKeyFrame>>, events: Vec<AnimationEvent>);
    fn set_hold_end(&self, hold_end: bool);
    fn animation_state(&self) -> AnimationState;
    fn bones(&self) -> Vec<ComRc<IEntity>>;
    fn set_frame_mirrors(&self, mirrors: Vec<(ComRc<IEntity>, ComRc<IEntity>)>);
}

impl IArmatureComponentExt for ComRc<crate::comdef::IArmatureComponent> {
    fn set_animation(&self, keyframes: Vec<Vec<AnimKeyFrame>>, events: Vec<AnimationEvent>) {
        self.inner::<ArmatureComponent>()
            .set_animation(keyframes, events)
    }
    fn set_hold_end(&self, hold_end: bool) {
        self.inner::<ArmatureComponent>().set_hold_end(hold_end)
    }
    fn animation_state(&self) -> AnimationState {
        self.inner::<ArmatureComponent>().animation_state()
    }
    fn bones(&self) -> Vec<ComRc<IEntity>> {
        self.inner::<ArmatureComponent>().bones()
    }
    fn set_frame_mirrors(&self, mirrors: Vec<(ComRc<IEntity>, ComRc<IEntity>)>) {
        self.inner::<ArmatureComponent>().set_frame_mirrors(mirrors)
    }
}

impl IComponentImpl for ArmatureComponent {
    fn on_loading(&self) {}

    fn on_unloading(&self) {
        self.event_manager.borrow_mut().clear_observers();
    }

    fn on_updating(&self, delta_sec: f32) {
        if self.animation_state() == AnimationState::Playing {
            let new_tick = *self.animation_tick.borrow() + delta_sec;
            if new_tick > *self.animation_length.borrow() {
                if *self.animation_looping.borrow() {
                    self.reset_animation_state();
                } else if *self.animation_hold_end.borrow() || self.frame_driven {
                    // Freeze on the final keyframe: clamp the clock and
                    // pause. For the skinned path the trailing
                    // `root_bone.update` below still runs this frame
                    // (each bone clamps its own `last_time` to its final
                    // key), so the held pose is the end of the clip;
                    // `Paused` then keeps it there without resetting the
                    // timestamps to 0. For the frame-driven path the
                    // engine-ticked frame bones likewise clamp at their
                    // final key, so a non-looping clip naturally holds —
                    // we must never `stop()` (which resets to frame 0 and
                    // would let the self-ticking frame bones replay).
                    self.animation_tick.replace(*self.animation_length.borrow());
                    self.animation_state.replace(AnimationState::Paused);
                } else {
                    self.stop();
                }
            } else {
                self.animation_tick.replace(new_tick);
            }

            // Skinned skeletons live outside the scene graph, so the
            // armature must advance + world-recompute them itself. Frame
            // -driven props are ordinary scene-graph entities the engine
            // already ticks and propagates, so doing it here would
            // double-advance the clock and reset world placement to the
            // origin.
            if !self.frame_driven {
                self.root_bone.update(delta_sec);
                self.root_bone.update_world_transform(&Transform::new());
                for (bone, frame) in self.frame_mirrors.borrow().iter() {
                    let mat = bone.transform().borrow().matrix().clone();
                    frame.transform().borrow_mut().set_matrix(mat);
                }
                self.event_manager.borrow_mut().tick(delta_sec);
            }
        }
    }
}
