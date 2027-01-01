use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crosscom::ComRc;

use crate::{
    comdef::{IComponent, IComponentImpl, IEntity, IHAnimBoneComponentImpl},
    math::{Mat44, Quaternion, Transform, Vec3},
    scene::CoreEntity,
};

use super::skinned_mesh::AnimKeyFrame;

/// Pluggable per-bone keyframe interpolation policy.
///
/// The engine ships [`DefaultBoneInterpolator`] (standard slerp + lerp).
/// Game-specific interpolation quirks (such as RenderWare type-1 polynomial
/// acos/sin and unnormalized quaternion matrices) plug in from game crates.
pub trait BoneInterpolator {
    fn sample_matrix(&self, frames: &[AnimKeyFrame], time: f32) -> Option<Mat44>;

    fn sample_matrix_on_track(&self, track: &BoneKeyframeTrack, time: f32) -> Option<Mat44> {
        self.sample_matrix(&track.frames, time)
    }
}

/// Standard quaternion slerp + position lerp bone interpolator.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultBoneInterpolator;

impl BoneInterpolator for DefaultBoneInterpolator {
    fn sample_matrix(&self, frames: &[AnimKeyFrame], time: f32) -> Option<Mat44> {
        let pose = sample_pose(frames, time)?;
        Some(pose_to_matrix(&pose))
    }

    fn sample_matrix_on_track(&self, track: &BoneKeyframeTrack, time: f32) -> Option<Mat44> {
        let pose = track.sample_pose(time)?;
        Some(pose_to_matrix(&pose))
    }
}

pub struct HAnimBoneComponent {
    entity: ComRc<IEntity>,
    id: u32,
    props: RefCell<HAnimBoneProps>,
    armature_clock: Cell<bool>,
    uses_default_interpolator: Cell<bool>,
}

ComObject_HAnimBoneComponent!(super::HAnimBoneComponent);

/// A handle known to be backed by a native HAnim component, not an arbitrary
/// implementation installed under the HAnim component UUID.
#[derive(Clone)]
pub struct CompactBoneTick(ComRc<IComponent>);

pub(super) struct BoneTickSnapshot {
    local: Transform,
    unoffset_local: Option<Mat44>,
    time: f32,
    cursor: Option<usize>,
}

impl BoneTickSnapshot {
    pub(super) fn assert_matches(&self, actual: &Self) {
        assert_eq!(self.time.to_bits(), actual.time.to_bits(), "bone clock");
        assert_eq!(self.cursor, actual.cursor, "bone key interval");
        assert_eq!(
            self.local.version(),
            actual.local.version(),
            "bone local revision"
        );
        assert_eq!(
            self.local
                .matrix()
                .floats()
                .map(|row| row.map(f32::to_bits)),
            actual
                .local
                .matrix()
                .floats()
                .map(|row| row.map(f32::to_bits)),
            "bone local matrix",
        );
    }
}

impl CompactBoneTick {
    pub fn component(&self) -> &ComRc<IComponent> {
        &self.0
    }

    pub(crate) fn eligible_for(&self, entity: &ComRc<IEntity>) -> bool {
        let bone = self.0.inner::<HAnimBoneComponent>();
        bone.entity.ptr_value() == entity.ptr_value() && bone.uses_default_interpolator.get()
    }

    pub(crate) fn tick(&self, delta_sec: f32) {
        self.0.inner::<HAnimBoneComponent>().on_updating(delta_sec);
    }

    pub(super) fn snapshot(&self) -> BoneTickSnapshot {
        let bone = self.0.inner::<HAnimBoneComponent>();
        let props = bone.props.borrow();
        BoneTickSnapshot {
            local: bone.local_transform().borrow().clone(),
            unoffset_local: props.unoffset_local,
            time: props.last_time,
            cursor: props.track.sorted_cursor.get(),
        }
    }

    pub(super) fn restore(&self, snapshot: BoneTickSnapshot) {
        let bone = self.0.inner::<HAnimBoneComponent>();
        let mut props = bone.props.borrow_mut();
        *bone.local_transform().borrow_mut() = snapshot.local;
        props.unoffset_local = snapshot.unoffset_local;
        props.last_time = snapshot.time;
        props.track.sorted_cursor.set(snapshot.cursor);
    }
}

struct HAnimBoneProps {
    bond_pose: Mat44,
    local_rotation_offset: Option<Mat44>,
    unoffset_local: Option<Mat44>,
    track: BoneKeyframeTrack,
    last_time: f32,
    max_time: f32,
    interpolator: Rc<dyn BoneInterpolator>,
}

/// An installed bone track with a reusable interval for ordered playback.
#[derive(Default)]
pub struct BoneKeyframeTrack {
    frames: Vec<AnimKeyFrame>,
    sorted_cursor: Cell<Option<usize>>,
}

impl BoneKeyframeTrack {
    fn new(frames: Vec<AnimKeyFrame>) -> Self {
        let sorted = frames
            .first()
            .is_some_and(|frame| frame.timestamp.is_finite())
            && frames.windows(2).all(|pair| {
                pair[1].timestamp.is_finite() && pair[0].timestamp <= pair[1].timestamp
            });
        Self {
            frames,
            sorted_cursor: Cell::new(sorted.then_some(0)),
        }
    }

    fn sample_segment(&self, time: f32) -> (usize, usize, f32) {
        let Some(cursor) = self.sorted_cursor.get() else {
            return sample_frames(&self.frames, time);
        };

        let frames = &self.frames;
        let last = frames.len() - 1;
        let contains = |index: usize| {
            frames[index].timestamp <= time && (index == last || time < frames[index + 1].timestamp)
        };
        let from = if contains(cursor) {
            cursor
        } else if cursor < last && contains(cursor + 1) {
            cursor + 1
        } else {
            frames
                .partition_point(|frame| frame.timestamp <= time)
                .saturating_sub(1)
        };
        self.sorted_cursor.set(Some(from));
        frame_segment(frames, time, from)
    }

    fn sample_pose(&self, time: f32) -> Option<AnimKeyFrame> {
        pose_from_segment(&self.frames, self.sample_segment(time))
    }
}

/// Select the keyframe segment containing `time` and the interpolation factor
/// within it.
///
/// Returns `(from_index, next_index, pct)` where `from_index` is the last
/// keyframe at or before `time`, `next_index` is the following keyframe (or
/// `from_index` itself at the end of the list), and `pct` is the clamped
/// `[0, 1]` blend factor across the segment's *duration*.
///
/// Also accepts unvalidated tracks, preserving the last matching key even
/// when timestamps are unordered.
pub fn sample_frames(frames: &[AnimKeyFrame], time: f32) -> (usize, usize, f32) {
    if frames.is_empty() {
        return (0, 0, 0.);
    }

    let from_index = frames
        .iter()
        .rposition(|t| t.timestamp <= time)
        .unwrap_or(0);

    frame_segment(frames, time, from_index)
}

fn frame_segment(frames: &[AnimKeyFrame], time: f32, from_index: usize) -> (usize, usize, f32) {
    let next_index = (from_index + 1).min(frames.len() - 1);

    let from_ts = frames[from_index].timestamp;
    let next_ts = frames[next_index].timestamp;
    let segment = next_ts - from_ts;
    let pct = if from_index == next_index || segment <= 0.0 {
        0.
    } else {
        ((time - from_ts) / segment).clamp(0.0, 1.0)
    };

    (from_index, next_index, pct)
}

pub(super) fn sample_pose(frames: &[AnimKeyFrame], time: f32) -> Option<AnimKeyFrame> {
    pose_from_segment(frames, sample_frames(frames, time))
}

fn pose_from_segment(
    frames: &[AnimKeyFrame],
    (from, to, weight): (usize, usize, f32),
) -> Option<AnimKeyFrame> {
    frames
        .get(from)
        .map(|from| blend_pose(from, &frames[to], weight))
}

fn blend_pose(from: &AnimKeyFrame, to: &AnimKeyFrame, weight: f32) -> AnimKeyFrame {
    AnimKeyFrame {
        rotation: Quaternion::slerp(&from.rotation, &to.rotation, weight),
        position: Vec3::lerp(&from.position, &to.position, weight),
        timestamp: from.timestamp,
    }
}

fn pose_to_matrix(pose: &AnimKeyFrame) -> Mat44 {
    let mut mat = pose.rotation.to_rotate_matrix();
    mat[0][3] = pose.position.x;
    mat[1][3] = pose.position.y;
    mat[2][3] = pose.position.z;
    mat
}

impl HAnimBoneProps {
    fn publish_local(&mut self, transform: &RefCell<Transform>, mut matrix: Mat44) {
        self.unoffset_local = self.local_rotation_offset.map(|offset| {
            let base = matrix;
            matrix.multiply(&offset);
            base
        });
        transform.borrow_mut().set_matrix(matrix);
    }

    fn update(&mut self, transform: &RefCell<Transform>, delta_sec: f32) {
        // `clear_animation` installs an empty track, and some shipped
        // animations carry fewer tracks than the armature has bones.
        // A bone with no keys simply keeps whatever pose it has.
        if self.track.frames.is_empty() {
            return;
        }

        self.last_time = self.last_time + delta_sec;

        // Hold on the final keyframe once this bone runs out of keys instead of
        // wrapping back to 0. Looping is the armature's responsibility: it
        // resets *every* bone's timestamp together via `reset_animation_state`,
        // which keeps all bones in phase. Wrapping here per-bone — using each
        // bone's own `max_time`, which differs because bones have different
        // keyframe counts/durations — desynced the skeleton and made the mesh
        // appear to split into disconnected parts.
        if self.last_time > self.max_time {
            self.last_time = self.max_time;
        }

        if let Some(matrix) = self
            .interpolator
            .sample_matrix_on_track(&self.track, self.last_time)
        {
            self.publish_local(transform, matrix);
        }
    }
}

impl HAnimBoneComponent {
    pub fn compact_tick(self) -> CompactBoneTick {
        CompactBoneTick(ComRc::from_object(self))
    }

    fn local_transform(&self) -> &RefCell<Transform> {
        self.entity.inner::<CoreEntity>().local_transform_cell()
    }

    pub fn set_interpolator(&self, interpolator: Rc<dyn BoneInterpolator>) {
        self.entity
            .inner::<CoreEntity>()
            .invalidate_compact_bone_plan();
        self.uses_default_interpolator.set(false);
        self.props.borrow_mut().interpolator = interpolator;
    }

    pub fn set_external_clock(&self, enabled: bool) {
        self.armature_clock.set(enabled);
    }

    pub fn sample_at(&self, time: f32) {
        let mut props = self.props.borrow_mut();
        props.last_time = time;
        props.update(self.local_transform(), 0.);
    }

    pub(super) fn start_pose(&self) -> Option<AnimKeyFrame> {
        self.props.borrow().track.sample_pose(0.)
    }

    pub(super) fn publish_blended_pose(&self, from: &AnimKeyFrame, to: &AnimKeyFrame, weight: f32) {
        self.props.borrow_mut().publish_local(
            self.local_transform(),
            pose_to_matrix(&blend_pose(from, to, weight)),
        );
    }

    pub fn new(entity: ComRc<IEntity>, id: u32) -> Self {
        Self {
            entity,
            id,
            armature_clock: Cell::new(false),
            uses_default_interpolator: Cell::new(true),
            props: RefCell::new(HAnimBoneProps {
                bond_pose: Mat44::new_identity(),
                local_rotation_offset: None,
                unoffset_local: None,
                track: BoneKeyframeTrack::default(),
                last_time: 0.,
                max_time: 0.,
                interpolator: Rc::new(DefaultBoneInterpolator),
            }),
        }
    }
}

impl IHAnimBoneComponentImpl for HAnimBoneComponent {
    fn reset_timestamp(&self) {
        self.props.borrow_mut().last_time = 0.;
    }
}

impl HAnimBoneComponent {
    /// Layer a local rotation over the sampled or held pose without restarting the track.
    pub fn set_local_rotation_offset(&self, rotation: Option<Mat44>) {
        let transform = self.local_transform();
        let mut props = self.props.borrow_mut();
        let base = props
            .unoffset_local
            .unwrap_or_else(|| *transform.borrow().matrix());
        props.local_rotation_offset = rotation;
        props.publish_local(transform, base);
    }

    /// Inherent counterpart to the formerly-IDL `set_keyframes`.
    ///
    /// A bone whose animation carries no track at all is legal in the
    /// shipped data (PAL4's M07 cutscene actors hit this); treating it
    /// as a fatal error aborts the process, because this runs behind a
    /// `extern "system"` COM thunk that cannot unwind.
    pub fn set_keyframes(&self, keyframes: Vec<AnimKeyFrame>) {
        let max_time = keyframes.last().map(|f| f.timestamp).unwrap_or(0.);
        let mut props = self.props.borrow_mut();
        props.max_time = max_time;
        props.track = BoneKeyframeTrack::new(keyframes);
    }

    /// Snap the bone back to its first keyframe (`t = 0.0`) and clear
    /// its track so engine-ticked frame-driven props freeze at frame 0
    /// instead of replaying on the next frame.
    pub fn reset_to_start_and_clear(&self) {
        let mut props = self.props.borrow_mut();
        if !props.track.frames.is_empty() {
            props.last_time = 0.;
            props.update(self.local_transform(), 0.);
            props.track = BoneKeyframeTrack::default();
            props.max_time = 0.;
        }
    }

    /// Inherent counterpart to the formerly-IDL `set_bond_pose`.
    pub fn set_bond_pose(&self, matrix: Mat44) {
        self.props.borrow_mut().bond_pose = matrix;
    }

    /// Inherent counterpart to the formerly-IDL `bond_pose`.
    pub fn bond_pose(&self) -> Mat44 {
        self.props.borrow().bond_pose.clone()
    }
}

/// Extension trait exposing `HAnimBoneComponent`'s formerly-IDL
/// accessors on a `ComRc<IHAnimBoneComponent>` handle.
pub trait IHAnimBoneComponentExt {
    fn bone_id(&self) -> u32;
    fn set_keyframes(&self, keyframes: Vec<AnimKeyFrame>);
    fn reset_to_start_and_clear(&self);
    fn set_bond_pose(&self, matrix: Mat44);
    fn bond_pose(&self) -> Mat44;
}

impl IHAnimBoneComponentExt for ComRc<crate::comdef::IHAnimBoneComponent> {
    fn bone_id(&self) -> u32 {
        self.inner::<HAnimBoneComponent>().id
    }
    fn set_keyframes(&self, keyframes: Vec<AnimKeyFrame>) {
        self.inner::<HAnimBoneComponent>().set_keyframes(keyframes)
    }
    fn reset_to_start_and_clear(&self) {
        self.inner::<HAnimBoneComponent>()
            .reset_to_start_and_clear()
    }
    fn set_bond_pose(&self, matrix: Mat44) {
        self.inner::<HAnimBoneComponent>().set_bond_pose(matrix)
    }
    fn bond_pose(&self) -> Mat44 {
        self.inner::<HAnimBoneComponent>().bond_pose()
    }
}

impl IComponentImpl for HAnimBoneComponent {
    fn on_loading(&self) {}

    fn on_unloading(&self) {}

    fn on_updating(&self, delta_sec: f32) {
        if self.armature_clock.get() {
            return;
        }

        self.props
            .borrow_mut()
            .update(self.local_transform(), delta_sec);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::comdef::IEntityExt;

    #[test]
    fn rotation_offset_can_retarget_and_clear_a_held_pose() {
        let entity = CoreEntity::create("head".into(), false);
        let bone = HAnimBoneComponent::new(entity.clone(), 1);
        let sample = AnimKeyFrame {
            rotation: Quaternion::new(0., 0., 0., 1.),
            position: Vec3::new(1., 2., 3.),
            timestamp: 0.,
        };
        bone.set_keyframes(vec![sample]);
        bone.sample_at(0.);
        let base = *entity.transform().borrow().matrix();
        let mut offset = Transform::new();
        offset.rotate_axis_angle_local(&Vec3::UP, 0.6);
        bone.set_local_rotation_offset(Some(*offset.matrix()));
        assert_ne!(entity.transform().borrow().matrix().floats(), base.floats());
        bone.sample_at(0.);
        offset.rotate_axis_angle_local(&Vec3::BACK, 0.3);
        bone.set_local_rotation_offset(Some(*offset.matrix()));
        let expected = Mat44::multiplied(&base, offset.matrix());
        assert_eq!(
            entity.transform().borrow().matrix().floats(),
            expected.floats()
        );
        bone.set_local_rotation_offset(None);
        assert_eq!(entity.transform().borrow().matrix().floats(), base.floats());
    }

    #[test]
    fn track_cursor_preserves_legacy_segments() {
        for timestamps in [
            &[][..],
            &[0.25],
            &[0.0, 0.25, 0.5, 0.5, 0.75, 1.0],
            &[0.25, 0.0, 0.5, 1.0, 0.75],
            &[0.0, f32::NAN, 1.0],
            &[f32::NEG_INFINITY, 0.0, f32::INFINITY],
        ] {
            let track = BoneKeyframeTrack::new(
                timestamps
                    .iter()
                    .map(|&timestamp| AnimKeyFrame {
                        rotation: Quaternion::new(0., 0., 0., 1.),
                        position: Vec3::new(0., 0., 0.),
                        timestamp,
                    })
                    .collect(),
            );
            for time in [
                -1.0,
                0.0,
                0.1,
                0.25,
                0.3,
                0.5,
                0.6,
                1.0,
                1.0,
                0.0,
                0.75,
                0.25,
                f32::NAN,
                0.5,
                f32::INFINITY,
                f32::NEG_INFINITY,
            ] {
                let (from, to, weight) = track.sample_segment(time);
                let expected = sample_frames(&track.frames, time);
                assert_eq!((from, to), (expected.0, expected.1));
                if expected.2.is_nan() {
                    assert!(weight.is_nan());
                } else {
                    assert_eq!(weight.to_bits(), expected.2.to_bits());
                }
            }
        }
    }
}
