use std::{
    any::Any,
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use crosscom::ComRc;

use crate::{
    comdef::{
        IAnimationEventObserver, IArmatureComponentImpl, IComponentImpl, IEntity, IEntityExt,
        IHAnimBoneComponent,
    },
    math::{Mat44, Transform},
    scene::{CoreEntity, DetachedPoseNode},
};

use super::{
    event::{AnimationEvent, AnimationEventManager},
    hanim_bone::{
        BoneInterpolator, CompactBoneTick, HAnimBoneComponent, IHAnimBoneComponentExt,
        sample_frames, sample_pose,
    },
    skinned_mesh::{AnimKeyFrame, AnimationState, SkinPalette},
};

/// Action returned by [`PlaybackPolicy::step`] to direct how [`ArmatureComponent`]
/// advances its clock, bones, and events on a tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlaybackStep {
    /// Fall back to the armature's default clock, loop, and repeat behavior.
    Default,
    /// Sample all bones explicitly at `time`, updating `animation_tick` and optionally pausing.
    SampleFrames { time: f32, pause: bool },
    /// Keep the current pose unchanged, optionally pausing.
    Hold { pause: bool },
    /// Advance a detached skeleton to `end` and emit `AnimationEventAdvance::End(end)`.
    DetachedEnd { end: f32, delta: f32, pause: bool },
    /// Rewind a detached skeleton to `0` and emit `AnimationEventAdvance::LoopEnd(end)`.
    DetachedLoopEnd { end: f32, pause: bool },
}

/// Snapshot of armature playback state passed into [`PlaybackPolicy::step`].
#[derive(Clone, Copy, Debug)]
pub struct PlaybackContext {
    pub tick: f32,
    pub delta_sec: f32,
    pub length: f32,
    pub looping: bool,
    pub hold_end: bool,
    pub frame_driven: bool,
}

/// Pluggable clip-clock and cycle-budget policy for [`ArmatureComponent`].
///
/// The engine's default path handles standard looping, finite repeat counts,
/// and hold-end clips. Game-specific clip-clock semantics (such as RenderWare
/// actor wrap timing and GOB frame-clock cycle/pause budgets) plug in via this
/// trait.
pub trait PlaybackPolicy: Any {
    fn as_any(&self) -> &dyn Any;
    fn on_set_animation(&self) {}
    fn on_clear_animation(&self) {}
    fn on_set_looping(&self, _looping: bool) {}
    /// Optional sample time to apply immediately on `stop()`.
    fn on_stop_sample_time(&self) -> Option<f32> {
        None
    }
    /// Whether `set_animation` should reset event cursors after installing events.
    fn reset_events_on_set_animation(&self) -> bool {
        false
    }
    fn step(&self, ctx: &PlaybackContext, repeat_count: &mut u32) -> PlaybackStep;
}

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

struct CompactDetachedTicks {
    valid: Rc<Cell<bool>>,
    bones: Vec<CompactBoneTick>,
    publication: Option<Vec<DetachedPoseNode>>,
    verify: bool,
}

pub struct ArmaturePoseStructure {
    pub frame_driven: bool,
    pub compact_ticks: bool,
    pub compact_publication: bool,
    pub mirrored_frames: usize,
    pub mirrored_frames_with_dependents: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoseWorkCounters {
    pub calls: u64,
    pub total_ns: u64,
}

struct PoseWorkTimer<'a> {
    start: crate::platform_time::Instant,
    counters: &'a Cell<PoseWorkCounters>,
}

impl Drop for PoseWorkTimer<'_> {
    fn drop(&mut self) {
        add_pose_work(self.counters, self.start.elapsed().as_nanos() as u64);
    }
}

fn add_pose_work(counters: &Cell<PoseWorkCounters>, elapsed: u64) {
    let mut sample = counters.get();
    sample.calls += 1;
    sample.total_ns += elapsed;
    counters.set(sample);
}

pub struct ArmaturePoseWork {
    pub capture_id: u64,
    pub tick: PoseWorkCounters,
    pub publication: PoseWorkCounters,
    pub palette_refresh: PoseWorkCounters,
    pub palette_all_hits: PoseWorkCounters,
    pub palette_all_hit_joint_visits: u64,
    pub palette_joint_visits: u64,
    pub palette_matrices_built: u64,
    pub projectile_socket_reads: u64,
    pub light_anchor_reads: u64,
}

#[derive(Default)]
struct PoseSocketReads {
    projectile: Cell<u64>,
    light: Cell<u64>,
}

struct PoseSocketOwner(Weak<PoseSocketReads>);

pub enum PoseSocketRead {
    Projectile,
    LightAnchor,
}

static POSE_CENSUS_ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// Count a known socket read only when the target is a registered mirrored frame.
pub fn record_pose_socket_read(frame: &ComRc<IEntity>, read: PoseSocketRead) {
    if POSE_CENSUS_ENABLED.get() == Some(&true) {
        tally_pose_socket_read(frame, read);
    }
}

fn tally_pose_socket_read(frame: &ComRc<IEntity>, read: PoseSocketRead) {
    if let Some(owner) = frame.inner::<CoreEntity>().user_data::<PoseSocketOwner>()
        && let Some(reads) = owner.0.upgrade()
    {
        let count = match read {
            PoseSocketRead::Projectile => &reads.projectile,
            PoseSocketRead::LightAnchor => &reads.light,
        };
        count.set(count.get() + 1);
    }
}

#[test]
fn pose_socket_reads_follow_mirror_registration() {
    let actor = CoreEntity::create("actor".into(), true);
    let bone = CoreEntity::create("bone".into(), true);
    let first = CoreEntity::create("first mirror".into(), true);
    let second = CoreEntity::create("second mirror".into(), true);
    let mut armature = ArmatureComponent::new(actor, bone.clone(), vec![bone.clone()]);
    armature.pose_work = Some(Box::new(PoseWorkCensus {
        capture_id: 1,
        tick: Cell::default(),
        publication: Cell::default(),
        palette_refresh: Cell::default(),
        palette_all_hits: Cell::default(),
        palette_all_hit_joint_visits: Cell::default(),
        palette_joint_visits: Cell::default(),
        palette_matrices_built: Cell::default(),
        socket_reads: Rc::default(),
    }));
    armature.set_frame_mirrors(vec![(bone.clone(), first.clone())]);
    tally_pose_socket_read(&first, PoseSocketRead::Projectile);
    tally_pose_socket_read(&second, PoseSocketRead::LightAnchor);
    armature.set_frame_mirrors(vec![(bone, second.clone())]);
    tally_pose_socket_read(&first, PoseSocketRead::Projectile);
    tally_pose_socket_read(&second, PoseSocketRead::LightAnchor);
    let work = armature.pose_work().unwrap();
    assert_eq!(
        (work.projectile_socket_reads, work.light_anchor_reads),
        (1, 1)
    );
}

#[test]
fn detached_pose_observer_sees_mirror_writes_including_repeated_poses() {
    use crate::{
        comdef::IComponent,
        math::{Quaternion, Vec3},
    };

    let actor = CoreEntity::create("actor".into(), true);
    let bone = CoreEntity::create("bone".into(), false);
    let mirror = CoreEntity::create("mirror".into(), true);
    let component = ComRc::<IComponent>::from_object(HAnimBoneComponent::new(bone.clone(), 1));
    bone.add_component(IHAnimBoneComponent::uuid(), component);
    bone.load();

    let armature = ArmatureComponent::new(actor, bone.clone(), vec![bone.clone()]);
    armature.set_frame_mirrors(vec![(bone, mirror.clone())]);
    let samples = Rc::new(RefCell::new(Vec::new()));
    let observer: Rc<dyn Fn()> = Rc::new({
        let samples = samples.clone();
        let mirror = mirror.transform();
        move || samples.borrow_mut().push(mirror.borrow().position().x)
    });
    armature.set_detached_pose_observer(Some(Rc::downgrade(&observer)));
    armature.advance_scene_pose(0.125);
    assert!(samples.borrow().is_empty());

    let key = |timestamp| AnimKeyFrame {
        rotation: Quaternion::new(0., 0., 0., 1.),
        position: Vec3::new(3., 0., 0.),
        timestamp,
    };
    armature.set_animation(vec![vec![key(0.), key(1.)]], vec![]);
    armature.publish_start_pose();
    armature.advance_scene_pose(0.125);
    assert_eq!(*samples.borrow(), [3., 3.]);
    armature.pause();
    armature.advance_scene_pose(0.125);
    assert_eq!(*samples.borrow(), [3., 3.]);

    drop(observer);
    armature.sample_bones_at(0.25);
    assert_eq!(*samples.borrow(), [3., 3.]);
}

struct PoseWorkCensus {
    capture_id: u64,
    tick: Cell<PoseWorkCounters>,
    publication: Cell<PoseWorkCounters>,
    palette_refresh: Cell<PoseWorkCounters>,
    palette_all_hits: Cell<PoseWorkCounters>,
    palette_all_hit_joint_visits: Cell<u64>,
    palette_joint_visits: Cell<u64>,
    palette_matrices_built: Cell<u64>,
    socket_reads: Rc<PoseSocketReads>,
}

impl PoseWorkCensus {
    fn new() -> Option<Box<Self>> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        POSE_CENSUS_ENABLED
            .get_or_init(|| std::env::var_os("RADIANCE_POSE_WORK_CENSUS").is_some_and(|v| v == "1"))
            .then(|| {
                Box::new(Self {
                    capture_id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
                    tick: Cell::default(),
                    publication: Cell::default(),
                    palette_refresh: Cell::default(),
                    palette_all_hits: Cell::default(),
                    palette_all_hit_joint_visits: Cell::default(),
                    palette_joint_visits: Cell::default(),
                    palette_matrices_built: Cell::default(),
                    socket_reads: Rc::default(),
                })
            })
    }

    fn measure(counters: &Cell<PoseWorkCounters>) -> PoseWorkTimer<'_> {
        PoseWorkTimer {
            start: crate::platform_time::Instant::now(),
            counters,
        }
    }
}

fn verify_compact_armature() -> bool {
    static VERIFY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *VERIFY.get_or_init(|| {
        std::env::var_os("RADIANCE_VERIFY_COMPACT_ARMATURE").is_some_and(|value| value == "1")
    })
}

pub struct ArmatureComponent {
    // Held so the armature owns a refcount on the entity it's attached to;
    // dropping this field would change the entity's ownership graph.
    #[allow(dead_code)]
    entity: ComRc<IEntity>,
    root_bone: ComRc<IEntity>,
    bones: Vec<ComRc<IEntity>>,
    compact_detached_ticks: RefCell<Option<CompactDetachedTicks>>,
    pose_work: Option<Box<PoseWorkCensus>>,
    skin_palettes: RefCell<Vec<Weak<RefCell<SkinPalette>>>>,
    animation_state: RefCell<AnimationState>,
    animation_length: RefCell<f32>,
    animation_looping: RefCell<bool>,
    playback_policy: RefCell<Option<Rc<dyn PlaybackPolicy>>>,
    /// Remaining cycles for a finite non-looping clip. The legacy clock
    /// keeps `1` on completion; policy-driven finite clips may count to zero.
    animation_repeat_count: RefCell<u32>,
    /// When set (and not looping), the clip plays through its finite
    /// repeat count and then *holds* on its final keyframe instead of
    /// stopping and snapping back to the start. Default `false`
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
    /// final keyframe. Default `false` is the skinned-actor path.
    frame_driven: bool,
    /// Optional `(detached_bone, scene_frame)` pairs mirrored each tick so
    /// rigid unskinned atomics attached to HAnim bone frames (e.g. weapons)
    /// follow the animated skeleton.
    frame_mirrors: RefCell<Vec<(ComRc<IEntity>, ComRc<IEntity>)>>,
    detached_pose_observer: RefCell<Option<Weak<dyn Fn()>>>,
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
            compact_detached_ticks: RefCell::new(None),
            pose_work: PoseWorkCensus::new(),
            skin_palettes: RefCell::new(Vec::new()),
            animation_state: RefCell::new(AnimationState::NoAnimation),
            animation_length: RefCell::new(0.),
            animation_looping: RefCell::new(false),
            playback_policy: RefCell::new(None),
            animation_repeat_count: RefCell::new(1),
            animation_hold_end: RefCell::new(false),
            frame_driven: false,
            frame_mirrors: RefCell::new(Vec::new()),
            detached_pose_observer: RefCell::new(None),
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
            compact_detached_ticks: RefCell::new(None),
            pose_work: PoseWorkCensus::new(),
            skin_palettes: RefCell::new(Vec::new()),
            animation_state: RefCell::new(AnimationState::NoAnimation),
            animation_length: RefCell::new(0.),
            animation_looping: RefCell::new(false),
            playback_policy: RefCell::new(None),
            animation_repeat_count: RefCell::new(1),
            animation_hold_end: RefCell::new(false),
            frame_driven: true,
            frame_mirrors: RefCell::new(Vec::new()),
            detached_pose_observer: RefCell::new(None),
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

    #[cfg(test)]
    pub(super) fn test_events(&self) -> std::cell::RefMut<'_, AnimationEventManager> {
        self.event_manager.borrow_mut()
    }

    /// Precompute child-first ticks for a detached tree of native bones
    /// with the default interpolator and no other updatable components.
    pub fn enable_compact_detached_ticks(
        &self,
        native_bones: &[CompactBoneTick],
        compact_publication: bool,
    ) -> bool {
        if self.frame_driven || native_bones.is_empty() {
            return false;
        }
        let mut plan = self.compact_detached_ticks.borrow_mut();
        if plan.as_ref().is_some_and(|plan| plan.valid.get()) {
            return true;
        }
        let valid = Rc::new(Cell::new(true));
        *plan = CoreEntity::plan_detached_bone_ticks(&self.root_bone, native_bones, &valid).map(
            |(bones, nodes)| CompactDetachedTicks {
                valid,
                bones,
                publication: compact_publication.then_some(nodes),
                verify: verify_compact_armature(),
            },
        );
        if plan.is_some() {
            crate::perf::count("mesh.armature_compact_plans", 1);
        }
        plan.is_some()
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
        if let Some(policy) = self.playback_policy.borrow().as_ref() {
            policy.on_clear_animation();
        }
        self.set_bones_external_clock(false);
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
        if let Some(policy) = self.playback_policy.borrow().as_ref() {
            policy.on_set_looping(looping);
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
        let sample_time = self
            .playback_policy
            .borrow()
            .as_ref()
            .and_then(|policy| policy.on_stop_sample_time());
        if let Some(time) = sample_time {
            self.sample_bones_at(time);
        }
    }
}

impl ArmatureComponent {
    /// Inherent counterpart to the formerly-IDL `set_animation`.
    pub fn set_animation(&self, keyframes: Vec<Vec<AnimKeyFrame>>, events: Vec<AnimationEvent>) {
        let reset_events = {
            let policy = self.playback_policy.borrow();
            if let Some(policy) = policy.as_ref() {
                policy.on_set_animation();
                policy.reset_events_on_set_animation()
            } else {
                false
            }
        };
        self.set_bones_external_clock(false);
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
        if reset_events {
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
            self.tick_detached_bones(0.);
            self.publish_detached_pose();
        }
    }

    /// Observe detached pose publication after the bone and mirror writes,
    /// including when a sample repeats the previous pose. The subscriber
    /// retains the callback; the armature does not own it.
    pub fn set_detached_pose_observer(&self, observer: Option<Weak<dyn Fn()>>) {
        self.detached_pose_observer.replace(observer);
    }

    /// Publish local bone edits without advancing the animation clock.
    pub fn refresh_detached_pose(&self) {
        if !self.frame_driven {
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

    pub(super) fn skin_palette(&self, mut bind: Vec<Mat44>) -> Rc<RefCell<SkinPalette>> {
        bind.truncate(self.bones.len());
        let mut palettes = self.skin_palettes.borrow_mut();
        palettes.retain(|palette| palette.strong_count() != 0);
        for palette in palettes.iter().filter_map(Weak::upgrade) {
            if palette.borrow().matches_bind(&bind) {
                return palette;
            }
        }
        let palette = Rc::new(RefCell::new(SkinPalette::new(bind)));
        palettes.push(Rc::downgrade(&palette));
        palette
    }

    /// Install a pluggable [`PlaybackPolicy`] governing clip clock and cycle budgets.
    pub fn set_playback_policy(&self, policy: Option<Rc<dyn PlaybackPolicy>>) {
        self.playback_policy.replace(policy);
    }

    /// Return the currently installed [`PlaybackPolicy`], if any.
    pub fn playback_policy(&self) -> Option<Rc<dyn PlaybackPolicy>> {
        self.playback_policy.borrow().clone()
    }

    /// Install a [`BoneInterpolator`] on every bone in this armature.
    pub fn set_bone_interpolator(&self, interpolator: Rc<dyn BoneInterpolator>) {
        for bone in &self.bones {
            bone.get_component(IHAnimBoneComponent::uuid())
                .unwrap()
                .query_interface::<IHAnimBoneComponent>()
                .unwrap()
                .inner::<HAnimBoneComponent>()
                .set_interpolator(interpolator.clone());
        }
    }

    /// Toggle whether bones are clocked externally by the armature rather than
    /// self-advancing during scene-graph updates.
    pub fn set_bones_external_clock(&self, enabled: bool) {
        for bone in &self.bones {
            bone.get_component(IHAnimBoneComponent::uuid())
                .unwrap()
                .query_interface::<IHAnimBoneComponent>()
                .unwrap()
                .inner::<HAnimBoneComponent>()
                .set_external_clock(enabled);
        }
    }

    /// Override the active clip's duration in seconds.
    pub fn set_animation_length(&self, length: f32) {
        self.animation_length.replace(length);
    }

    /// Seek an externally sampled clip without changing its playback state.
    pub fn seek_sampled_animation(&self, time: f32) {
        self.animation_tick.replace(time);
        self.sample_bones_at(time);
    }

    /// Sample every bone in this armature at `time`.
    pub fn sample_bones_at(&self, time: f32) {
        for bone in &self.bones {
            bone.get_component(IHAnimBoneComponent::uuid())
                .unwrap()
                .query_interface::<IHAnimBoneComponent>()
                .unwrap()
                .inner::<HAnimBoneComponent>()
                .sample_at(time);
        }
        if !self.frame_driven {
            self.publish_detached_pose();
        }
    }

    pub fn set_frame_mirrors(&self, mirrors: Vec<(ComRc<IEntity>, ComRc<IEntity>)>) {
        let old = self.frame_mirrors.replace(mirrors);
        if let Some(work) = &self.pose_work {
            let owner = Rc::new(PoseSocketOwner(Rc::downgrade(&work.socket_reads)));
            for (_, frame) in old {
                let entity = frame.inner::<CoreEntity>();
                if entity
                    .user_data::<PoseSocketOwner>()
                    .is_some_and(|previous| previous.0.ptr_eq(&owner.0))
                {
                    entity.set_user_data::<PoseSocketOwner>(None);
                }
            }
            for (_, frame) in self.frame_mirrors.borrow().iter() {
                frame
                    .inner::<CoreEntity>()
                    .set_user_data(Some(owner.clone()));
            }
        }
    }

    /// Structural pose dependencies for captures, not a record of live reads.
    pub fn pose_structure(&self) -> ArmaturePoseStructure {
        let compact = self.compact_detached_ticks.borrow();
        let valid = compact.as_ref().filter(|plan| plan.valid.get());
        let mirrors = self.frame_mirrors.borrow();
        let frames: std::collections::HashSet<_> =
            mirrors.iter().map(|(_, frame)| frame.ptr_value()).collect();
        ArmaturePoseStructure {
            frame_driven: self.frame_driven,
            compact_ticks: valid.is_some(),
            compact_publication: valid.is_some_and(|plan| plan.publication.is_some()),
            mirrored_frames: mirrors.len(),
            mirrored_frames_with_dependents: mirrors
                .iter()
                .filter(|(_, frame)| {
                    frame.get_rendering_component().is_some()
                        || frame
                            .children()
                            .iter()
                            .any(|child| !frames.contains(&child.ptr_value()))
                })
                .count(),
        }
    }

    pub fn pose_work(&self) -> Option<ArmaturePoseWork> {
        self.pose_work.as_ref().map(|work| ArmaturePoseWork {
            capture_id: work.capture_id,
            tick: work.tick.get(),
            publication: work.publication.get(),
            palette_refresh: work.palette_refresh.get(),
            palette_all_hits: work.palette_all_hits.get(),
            palette_all_hit_joint_visits: work.palette_all_hit_joint_visits.get(),
            palette_joint_visits: work.palette_joint_visits.get(),
            palette_matrices_built: work.palette_matrices_built.get(),
            projectile_socket_reads: work.socket_reads.projectile.get(),
            light_anchor_reads: work.socket_reads.light.get(),
        })
    }

    pub(super) fn measure_palette_refresh(
        &self,
        joint_count: usize,
        refresh: impl FnOnce() -> (u64, bool),
    ) -> (u64, bool) {
        let Some(work) = &self.pose_work else {
            return refresh();
        };
        let start = crate::platform_time::Instant::now();
        let result = refresh();
        let elapsed = start.elapsed().as_nanos() as u64;
        add_pose_work(&work.palette_refresh, elapsed);
        if joint_count > 0 && result.0 == 0 {
            add_pose_work(&work.palette_all_hits, elapsed);
            work.palette_all_hit_joint_visits
                .set(work.palette_all_hit_joint_visits.get() + joint_count as u64);
        }
        work.palette_joint_visits
            .set(work.palette_joint_visits.get() + joint_count as u64);
        work.palette_matrices_built
            .set(work.palette_matrices_built.get() + result.0);
        result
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
        let _census = self
            .pose_work
            .as_ref()
            .map(|work| PoseWorkCensus::measure(&work.publication));
        let _timer = crate::perf::timer("mesh.armature_publish_ns");
        crate::perf::time("mesh.armature_world_propagation_ns", || {
            if let Some(plan) = self.compact_detached_ticks.borrow_mut().as_mut()
                && plan.valid.get()
                && let Some(nodes) = plan.publication.as_mut()
            {
                if plan.verify {
                    let before: Vec<_> = nodes.iter().map(DetachedPoseNode::snapshot).collect();
                    self.root_bone.update_world_transform(&Transform::new());
                    let reference: Vec<_> = nodes.iter().map(DetachedPoseNode::snapshot).collect();
                    for (node, snapshot) in nodes.iter().zip(before) {
                        node.restore(snapshot);
                    }
                    DetachedPoseNode::publish(nodes);
                    for (node, (world, local_version)) in nodes.iter().zip(reference) {
                        let (actual, actual_local_version) = node.snapshot();
                        assert_eq!(
                            local_version, actual_local_version,
                            "bone publication revision"
                        );
                        assert_eq!(world.version(), actual.version(), "bone world revision");
                        assert_eq!(
                            world.matrix().floats().map(|row| row.map(f32::to_bits)),
                            actual.matrix().floats().map(|row| row.map(f32::to_bits)),
                            "bone world matrix",
                        );
                    }
                    crate::perf::count("mesh.armature_verified_publications", 1);
                } else {
                    DetachedPoseNode::publish(nodes);
                }
                return;
            }
            self.root_bone.update_world_transform(&Transform::new());
        });
        {
            let mirrors = self.frame_mirrors.borrow();
            if !mirrors.is_empty() {
                let _socket_timer = crate::perf::timer("mesh.armature_frame_mirrors_ns");
                for (bone, frame) in mirrors.iter() {
                    let mat = bone.transform().borrow().matrix().clone();
                    frame.transform().borrow_mut().set_matrix(mat);
                }
            }
        }
        let observer = self
            .detached_pose_observer
            .borrow()
            .as_ref()
            .and_then(Weak::upgrade);
        if let Some(observer) = observer {
            observer();
        }
    }

    fn tick_detached_bones(&self, delta_sec: f32) {
        let _census = self
            .pose_work
            .as_ref()
            .map(|work| PoseWorkCensus::measure(&work.tick));
        let _timer = crate::perf::timer("mesh.armature_bone_tick_ns");
        {
            let mut compact = self.compact_detached_ticks.borrow_mut();
            if let Some(plan) = compact.as_ref() {
                if plan.valid.get() {
                    if plan.verify {
                        let before: Vec<_> =
                            plan.bones.iter().map(CompactBoneTick::snapshot).collect();
                        self.root_bone
                            .inner::<CoreEntity>()
                            .update_detached_bones(delta_sec);
                        let reference: Vec<_> =
                            plan.bones.iter().map(CompactBoneTick::snapshot).collect();
                        for (bone, snapshot) in plan.bones.iter().zip(before) {
                            bone.restore(snapshot);
                        }
                        for (bone, expected) in plan.bones.iter().zip(reference) {
                            bone.tick(delta_sec);
                            expected.assert_matches(&bone.snapshot());
                        }
                        crate::perf::count("mesh.armature_verified_ticks", 1);
                        return;
                    }
                    for bone in &plan.bones {
                        bone.tick(delta_sec);
                    }
                    return;
                }
                compact.take();
                crate::perf::count("mesh.armature_compact_invalidations", 1);
            }
        }
        self.root_bone
            .inner::<CoreEntity>()
            .update_detached_bones(delta_sec);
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
            self.tick_detached_bones(0.);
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
            let _timer = crate::perf::timer("mesh.armature_advance_ns");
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
            if let Some(policy) = self.playback_policy.borrow().clone() {
                let ctx = PlaybackContext {
                    tick,
                    delta_sec,
                    length,
                    looping: self.animation_looping(),
                    hold_end: *self.animation_hold_end.borrow(),
                    frame_driven: self.frame_driven,
                };
                let step = {
                    let mut repeat = self.animation_repeat_count.borrow_mut();
                    policy.step(&ctx, &mut repeat)
                };
                match step {
                    PlaybackStep::Default => {}
                    PlaybackStep::Hold { pause } => {
                        if pause {
                            self.pause();
                        }
                        return None;
                    }
                    PlaybackStep::SampleFrames { time, pause } => {
                        if pause {
                            self.pause();
                        }
                        self.animation_tick.replace(time);
                        self.sample_bones_at(time);
                        return None;
                    }
                    PlaybackStep::DetachedEnd { end, delta, pause } => {
                        if pause {
                            self.pause();
                        }
                        self.animation_tick.replace(end);
                        self.tick_detached_bones(delta);
                        self.publish_detached_pose();
                        return Some(AnimationEventAdvance::End(end));
                    }
                    PlaybackStep::DetachedLoopEnd { end, pause } => {
                        if pause {
                            self.pause();
                        }
                        self.rewind_pose();
                        self.tick_detached_bones(0.);
                        self.publish_detached_pose();
                        return Some(AnimationEventAdvance::LoopEnd(end));
                    }
                }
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
                self.tick_detached_bones(delta_sec);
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
