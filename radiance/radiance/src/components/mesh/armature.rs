use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crosscom::ComRc;

use crate::{
    comdef::{
        IAnimationEventObserver, IArmatureComponentImpl, IComponentImpl, IEntity, IEntityExt,
        IHAnimBoneComponent,
    },
    math::{Mat44, Transform},
};

use super::{
    event::{AnimationEvent, AnimationEventManager},
    hanim_bone::{HAnimBoneComponent, IHAnimBoneComponentExt, sample_frames, sample_pose},
    skinned_mesh::{AnimKeyFrame, AnimationState},
};

struct StartPoseBlend {
    duration: f32,
    remaining: f32,
    poses: Vec<(ComRc<IHAnimBoneComponent>, AnimKeyFrame, AnimKeyFrame)>,
}

#[derive(Clone, Copy)]
pub(crate) enum AnimationEventAdvance {
    Delta(f32),
    LoopEnd(f32),
    End(f32),
}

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
    renderware_actor_playback: Cell<bool>,
    renderware_script_action: Cell<bool>,
    renderware_frame_clock: Cell<bool>,
    renderware_gob_cycles: Cell<u32>,
    renderware_gob_paused: Cell<bool>,
    /// Remaining cycles for a finite non-looping clip. The legacy clock
    /// keeps `1` on completion; native-mode finite clips count to zero.
    animation_repeat_count: RefCell<u32>,
    /// When set (and not looping), the clip plays through its finite
    /// repeat count and then *holds* on its final keyframe instead of
    /// stopping and snapping back to the start. Used by fallback ACTION
    /// playback and `giObjectDoAction(..., -1, ...)`. Default `false`
    /// preserves the actor one-shot behaviour (stop + reset).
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
    playback_rate: RefCell<Option<Rc<Cell<f32>>>>,
    skip_scene_pose: Cell<bool>,
    animation_tick: RefCell<f32>,
    event_manager: RefCell<AnimationEventManager>,
    start_pose_blend: RefCell<Option<StartPoseBlend>>,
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
            renderware_actor_playback: Cell::new(false),
            renderware_script_action: Cell::new(false),
            renderware_frame_clock: Cell::new(false),
            renderware_gob_cycles: Cell::new(0),
            renderware_gob_paused: Cell::new(false),
            animation_repeat_count: RefCell::new(1),
            animation_hold_end: RefCell::new(false),
            frame_driven: false,
            frame_mirrors: RefCell::new(Vec::new()),
            playback_rate: RefCell::new(None),
            skip_scene_pose: Cell::new(false),
            animation_tick: RefCell::new(0.),
            event_manager: RefCell::new(AnimationEventManager::new()),
            start_pose_blend: RefCell::new(None),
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
            renderware_actor_playback: Cell::new(false),
            renderware_script_action: Cell::new(false),
            renderware_frame_clock: Cell::new(false),
            renderware_gob_cycles: Cell::new(0),
            renderware_gob_paused: Cell::new(false),
            animation_repeat_count: RefCell::new(1),
            animation_hold_end: RefCell::new(false),
            frame_driven: true,
            frame_mirrors: RefCell::new(Vec::new()),
            playback_rate: RefCell::new(None),
            skip_scene_pose: Cell::new(false),
            animation_tick: RefCell::new(0.),
            event_manager: RefCell::new(AnimationEventManager::new()),
            start_pose_blend: RefCell::new(None),
        }
    }

    fn reset_animation_state(&self) {
        self.event_manager.borrow_mut().reset();
        self.rewind_pose();
    }

    fn rewind_pose(&self) {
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
        self.renderware_script_action.set(false);
        self.renderware_gob_paused.set(false);
        self.set_renderware_frame_clock(false);
        self.start_pose_blend.take();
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
        if looping {
            self.renderware_script_action.set(false);
        }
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
        self.start_pose_blend.take();
        self.animation_state.replace(AnimationState::Stopped);
        self.reset_animation_state();
        if self.renderware_frame_clock.get() {
            self.sample_renderware_frames(0.);
        }
    }
}

impl ArmatureComponent {
    /// Inherent counterpart to the formerly-IDL `set_animation`.
    pub fn set_animation(&self, keyframes: Vec<Vec<AnimKeyFrame>>, events: Vec<AnimationEvent>) {
        self.renderware_script_action.set(false);
        self.renderware_gob_paused.set(false);
        self.set_renderware_frame_clock(false);
        self.start_pose_blend.take();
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

        // The new clip's pose and markers must start on the same clock.
        self.reset_animation_state();

        self.animation_state.replace(AnimationState::Playing);
        self.animation_length.replace(animation_length);
        self.animation_repeat_count.replace(1);
        let mut event_manager = self.event_manager.borrow_mut();
        event_manager.set_events(events);
        if self.renderware_actor_playback.get() {
            event_manager.reset();
        }
    }

    /// Blend the two clips' start poses before advancing the destination clock.
    /// Only detached skeletons with a prior pose can blend.
    pub fn set_animation_with_start_pose_blend(
        &self,
        keyframes: Vec<Vec<AnimKeyFrame>>,
        events: Vec<AnimationEvent>,
        duration: f32,
    ) {
        let poses = if !self.frame_driven && duration.is_finite() && duration > 0. {
            self.bones
                .iter()
                .zip(&keyframes)
                .filter_map(|(bone, track)| {
                    let component = bone
                        .get_component(IHAnimBoneComponent::uuid())?
                        .query_interface::<IHAnimBoneComponent>()?;
                    let from = component.inner::<HAnimBoneComponent>().start_pose()?;
                    let to = sample_pose(track, 0.)?;
                    Some((component, from, to))
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        self.set_animation(keyframes, events);
        if !poses.is_empty() {
            self.start_pose_blend.replace(Some(StartPoseBlend {
                duration,
                remaining: duration,
                poses,
            }));
        }
    }

    /// Publish a newly installed detached clip at time zero without dispatching events.
    pub fn publish_start_pose(&self) {
        if !self.frame_driven && self.animation_tick() == 0. {
            self.event_manager.borrow_mut().reset();
            self.root_bone.update(0.);
            self.publish_detached_pose();
        }
    }

    /// Set how many complete cycles a non-looping clip plays before
    /// stopping or holding at the end. Values `< 1` clamp to `1`.
    pub fn set_repeat_count(&self, count: u32) {
        self.animation_repeat_count.replace(count.max(1));
    }

    /// Remaining finite cycles for the current non-looping clip.
    pub fn animation_repeat_count(&self) -> u32 {
        *self.animation_repeat_count.borrow()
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

    /// Use PAL4's RenderWare actor playback and type-1 pose sampling.
    pub fn use_renderware_actor_playback(&self) {
        self.renderware_actor_playback.set(true);
        for bone in &self.bones {
            bone.get_component(IHAnimBoneComponent::uuid())
                .unwrap()
                .query_interface::<IHAnimBoneComponent>()
                .unwrap()
                .inner::<HAnimBoneComponent>()
                .use_renderware_type_one();
        }
    }

    /// Configure an installed PAL4 actor clip for a positive script count.
    pub fn set_renderware_script_cycles(&self, cycles: u32) {
        debug_assert!(self.renderware_actor_playback.get() && cycles > 0);
        self.renderware_script_action.set(true);
        self.set_looping(false);
        self.set_repeat_count(cycles);
        self.set_hold_end(cycles == 1);
    }

    /// Start a rigid type-1 ACTION clip on the authoritative clip clock.
    pub fn play_renderware_action(
        &self,
        keyframes: Vec<Vec<AnimKeyFrame>>,
        duration: f32,
        play_times: i32,
    ) {
        self.set_renderware_gob_cycles(play_times);
        self.start_renderware_frame_action(keyframes, duration, play_times);
    }

    /// Set the authored ACTION budget independently of the current script clip.
    pub fn set_renderware_gob_cycles(&self, play_times: i32) {
        self.renderware_gob_cycles.set(play_times.max(0) as u32);
    }

    fn start_renderware_frame_action(
        &self,
        keyframes: Vec<Vec<AnimKeyFrame>>,
        duration: f32,
        play_times: i32,
    ) {
        debug_assert!(self.frame_driven && duration.is_finite() && duration > 0.);
        self.set_animation(keyframes, Vec::new());
        self.animation_length.replace(duration);
        self.set_looping(play_times <= 0);
        self.set_repeat_count(play_times.max(1) as u32);
        self.set_hold_end(false);
        self.set_renderware_frame_clock(true);
        self.sample_renderware_frames(0.);
    }

    /// Start a rigid type-1 clip owned by a PAL4 `giObjectDoAction` task.
    pub fn play_renderware_object_script_action(
        &self,
        keyframes: Vec<Vec<AnimKeyFrame>>,
        duration: f32,
        play_times: i32,
    ) {
        self.start_renderware_frame_action(keyframes, duration, play_times);
        self.renderware_script_action.set(true);
        if play_times == -1 {
            self.set_looping(false);
            self.set_hold_end(true);
        }
    }

    fn set_renderware_frame_clock(&self, enabled: bool) {
        if self.renderware_frame_clock.replace(enabled) != enabled {
            for bone in &self.bones {
                bone.get_component(IHAnimBoneComponent::uuid())
                    .unwrap()
                    .query_interface::<IHAnimBoneComponent>()
                    .unwrap()
                    .inner::<HAnimBoneComponent>()
                    .set_renderware_frame_clock(enabled);
            }
        }
    }

    fn sample_renderware_frames(&self, time: f32) {
        for bone in &self.bones {
            bone.get_component(IHAnimBoneComponent::uuid())
                .unwrap()
                .query_interface::<IHAnimBoneComponent>()
                .unwrap()
                .inner::<HAnimBoneComponent>()
                .sample_at(time);
        }
    }

    pub fn set_frame_mirrors(&self, mirrors: Vec<(ComRc<IEntity>, ComRc<IEntity>)>) {
        self.frame_mirrors.replace(mirrors);
    }

    /// Bind a shared playback rate for detached bones and their animation events.
    /// Frame-driven armatures keep their scene-graph clock.
    pub fn bind_playback_rate(&self, rate: Rc<Cell<f32>>) {
        if !self.frame_driven {
            self.playback_rate.replace(Some(rate));
        }
    }

    pub fn frame_for_bone_id(&self, id: u32) -> Option<ComRc<IEntity>> {
        let matches_id = |bone: &ComRc<IEntity>| {
            bone.get_component(IHAnimBoneComponent::uuid())
                .and_then(|component| component.query_interface::<IHAnimBoneComponent>())
                .is_some_and(|component| component.bone_id() == id)
        };
        if self.is_frame_driven() {
            self.bones.iter().find(|bone| matches_id(bone)).cloned()
        } else {
            self.frame_mirrors
                .borrow()
                .iter()
                .find(|(bone, _)| matches_id(bone))
                .map(|(_, frame)| frame.clone())
        }
    }
}

/// Extension trait exposing `ArmatureComponent`'s formerly-IDL
/// accessors on a `ComRc<IArmatureComponent>` handle.
pub trait IArmatureComponentExt {
    fn set_animation(&self, keyframes: Vec<Vec<AnimKeyFrame>>, events: Vec<AnimationEvent>);
    fn set_repeat_count(&self, count: u32);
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
    fn set_repeat_count(&self, count: u32) {
        self.inner::<ArmatureComponent>().set_repeat_count(count)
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

impl ArmatureComponent {
    /// Publish an externally clocked clip without installing scene-ticked tracks.
    pub fn publish_sampled_pose(
        &self,
        tracks: &[Vec<AnimKeyFrame>],
        time: f32,
        sample_matrix: impl Fn(&AnimKeyFrame, &AnimKeyFrame, f32) -> Mat44,
    ) {
        for (bone, frames) in self.bones.iter().zip(tracks) {
            let (from, to, weight) = sample_frames(frames, time);
            if let Some(from) = frames.get(from) {
                let matrix = sample_matrix(from, &frames[to], weight);
                bone.transform().borrow_mut().set_matrix(matrix);
            }
        }
        if !self.frame_driven {
            self.publish_detached_pose();
        }
    }

    fn publish_detached_pose(&self) {
        self.root_bone.update_world_transform(&Transform::new());
        for (bone, frame) in self.frame_mirrors.borrow().iter() {
            let mat = bone.transform().borrow().matrix().clone();
            frame.transform().borrow_mut().set_matrix(mat);
        }
    }

    fn advance_start_pose_blend(&self, delta_sec: f32) -> bool {
        let mut active = self.start_pose_blend.borrow_mut();
        let Some(blend) = active.as_mut() else {
            return false;
        };
        let weight = 1. - blend.remaining / blend.duration;
        blend.remaining -= delta_sec;
        if blend.remaining <= 0. {
            *active = None;
            self.root_bone.update(0.);
        } else {
            for (bone, from, to) in &blend.poses {
                bone.inner::<HAnimBoneComponent>()
                    .publish_blended_pose(from, to, weight);
            }
        }
        self.publish_detached_pose();
        true
    }

    pub fn is_frame_driven(&self) -> bool {
        self.frame_driven
    }

    pub(crate) fn advance_before_scene_pose(
        &self,
        delta_sec: f32,
    ) -> Option<AnimationEventAdvance> {
        self.skip_scene_pose.set(true);
        self.advance_pose(delta_sec)
    }

    pub(crate) fn advance_scene_pose(&self, delta_sec: f32) -> Option<AnimationEventAdvance> {
        if self.skip_scene_pose.replace(false) {
            return None;
        }
        self.advance_pose(delta_sec)
    }

    pub(crate) fn advance_pose(&self, delta_sec: f32) -> Option<AnimationEventAdvance> {
        if self.animation_state() == AnimationState::Playing {
            let delta_sec = delta_sec
                * self
                    .playback_rate
                    .borrow()
                    .as_ref()
                    .map_or(1.0, |r| r.get());
            if self.advance_start_pose_blend(delta_sec) {
                return None;
            }
            let tick = self.animation_tick();
            let new_tick = tick + delta_sec;
            let length = *self.animation_length.borrow();
            if self.renderware_frame_clock.get() {
                if self.renderware_script_action.get()
                    && !self.animation_looping()
                    && self.animation_repeat_count() == 0
                {
                    // The positive-count task finishes one poll after it counts
                    // the final wrap, without advancing the clip again.
                    self.pause();
                    return None;
                }
                if self.renderware_gob_paused.get() {
                    // A paused native model retains its last completion flag.
                    self.animation_repeat_count
                        .replace(self.animation_repeat_count().saturating_sub(1));
                    return None;
                }
                let time = if new_tick >= length {
                    let gob_cycles = self.renderware_gob_cycles.get();
                    let gob_stops = gob_cycles == 1;
                    self.renderware_gob_cycles.set(gob_cycles.saturating_sub(1));
                    let hold_end = if !self.animation_looping() {
                        let remaining = self.animation_repeat_count().saturating_sub(1);
                        self.animation_repeat_count.replace(remaining);
                        let hold_end = *self.animation_hold_end.borrow();
                        if remaining == 0 && (hold_end || !self.renderware_script_action.get()) {
                            self.pause();
                        } else if gob_stops {
                            self.renderware_gob_paused.set(true);
                        }
                        hold_end
                    } else {
                        if gob_stops {
                            self.pause();
                        }
                        false
                    };
                    // The model rewinds before the task decides where to pause.
                    if hold_end { length } else { 0. }
                } else {
                    new_tick
                };
                self.animation_tick.replace(time);
                self.sample_renderware_frames(time);
                return None;
            }
            if self.renderware_script_action.get() && new_tick >= length {
                let remaining = self.animation_repeat_count().saturating_sub(1);
                self.animation_repeat_count.replace(remaining);
                if remaining == 0 {
                    self.pause();
                }
                let advance = if *self.animation_hold_end.borrow() {
                    self.animation_tick.replace(length);
                    self.root_bone.update(length - tick);
                    AnimationEventAdvance::End(length)
                } else {
                    self.rewind_pose();
                    self.root_bone.update(0.);
                    AnimationEventAdvance::LoopEnd(length)
                };
                self.publish_detached_pose();
                return Some(advance);
            }
            if self.renderware_actor_playback.get()
                && !self.frame_driven
                && *self.animation_looping.borrow()
                && length > 0.
                && new_tick >= length
            {
                self.rewind_pose();
                self.root_bone.update(0.);
                self.publish_detached_pose();
                return Some(AnimationEventAdvance::LoopEnd(length));
            }
            if new_tick > length {
                if *self.animation_looping.borrow() {
                    self.reset_animation_state();
                } else {
                    let remaining = *self.animation_repeat_count.borrow();
                    if remaining > 1 {
                        self.animation_repeat_count.replace(remaining - 1);
                        self.reset_animation_state();
                    } else if *self.animation_hold_end.borrow() {
                        // Freeze on the final keyframe: clamp the clock and
                        // pause. For the skinned path the trailing
                        // `root_bone.update` below still runs this frame
                        // (each bone clamps its own `last_time` to its final
                        // key), so the held pose is the end of the clip;
                        // `Paused` then keeps it there without resetting the
                        // timestamps to 0. For the frame-driven path the
                        // engine-ticked frame bones likewise clamp at their
                        // final key, so a non-looping clip naturally holds.
                        self.animation_tick.replace(*self.animation_length.borrow());
                        self.animation_state.replace(AnimationState::Paused);
                    } else if self.frame_driven {
                        // Frame-driven props self-tick via each bone's
                        // `HAnimBoneComponent::on_updating`, so simply calling
                        // `stop()` (which resets timestamps to 0) would let
                        // them replay. Snap each bone back to keyframe 0 and
                        // clear its track so the prop freezes at its start pose.
                        self.event_manager.borrow_mut().reset();
                        self.animation_tick.replace(0.);
                        for b in &self.bones {
                            b.get_component(IHAnimBoneComponent::uuid())
                                .unwrap()
                                .query_interface::<IHAnimBoneComponent>()
                                .unwrap()
                                .reset_to_start_and_clear();
                        }
                        self.animation_state.replace(AnimationState::Stopped);
                    } else {
                        self.stop();
                    }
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
                self.publish_detached_pose();
                return Some(AnimationEventAdvance::Delta(delta_sec));
            }
        }
        None
    }

    pub(crate) fn dispatch_events(&self, advance: AnimationEventAdvance) {
        let mut events = self.event_manager.borrow_mut();
        match advance {
            AnimationEventAdvance::Delta(delta) => events.tick(delta),
            AnimationEventAdvance::End(end) => events.tick_to(end),
            AnimationEventAdvance::LoopEnd(end) => {
                events.tick_to(end);
                events.reset();
            }
        }
    }
}

impl IComponentImpl for ArmatureComponent {
    fn on_loading(&self) {}

    fn on_unloading(&self) {
        self.skip_scene_pose.set(false);
        self.event_manager.borrow_mut().clear_observers();
    }

    fn on_updating(&self, delta_sec: f32) {
        if let Some(advance) = self.advance_scene_pose(delta_sec) {
            self.dispatch_events(advance);
        }
    }
}
