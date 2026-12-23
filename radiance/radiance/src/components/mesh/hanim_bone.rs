use std::cell::{Cell, RefCell};

use crosscom::ComRc;

use crate::{
    comdef::{IComponentImpl, IEntity, IEntityExt, IHAnimBoneComponentImpl},
    math::{Mat44, Quaternion, Vec3},
};

use super::skinned_mesh::AnimKeyFrame;

pub struct HAnimBoneComponent {
    entity: ComRc<IEntity>,
    id: u32,
    props: RefCell<HAnimBoneProps>,
    armature_clock: Cell<bool>,
}

ComObject_HAnimBoneComponent!(super::HAnimBoneComponent);

struct HAnimBoneProps {
    bond_pose: Mat44,
    local_rotation_offset: Option<Mat44>,
    frames: Vec<AnimKeyFrame>,
    last_time: f32,
    max_time: f32,
    renderware_type_one: bool,
}

/// Select the keyframe segment containing `time` and the interpolation factor
/// within it.
///
/// Returns `(from_index, next_index, pct)` where `from_index` is the last
/// keyframe at or before `time`, `next_index` is the following keyframe (or
/// `from_index` itself at the end of the list), and `pct` is the clamped
/// `[0, 1]` blend factor across the segment's *duration*.
///
/// Extracted as a pure function so the off-by-one / denominator behaviour can
/// be unit-tested without an entity. `frames` is assumed non-empty and sorted
/// by ascending `timestamp` (the loaders guarantee both).
pub(super) fn sample_frames(frames: &[AnimKeyFrame], time: f32) -> (usize, usize, f32) {
    if frames.is_empty() {
        return (0, 0, 0.);
    }

    let from_index = frames
        .iter()
        .rposition(|t| t.timestamp <= time)
        .unwrap_or(0);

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
    let (from, to, weight) = sample_frames(frames, time);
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

fn publish_pose(entity: &ComRc<IEntity>, pose: &AnimKeyFrame, offset: Option<&Mat44>) {
    let mut mat = pose.rotation.to_rotate_matrix();
    if let Some(offset) = offset {
        mat.multiply(offset);
    }
    mat[0][3] = pose.position.x;
    mat[1][3] = pose.position.y;
    mat[2][3] = pose.position.z;
    entity.transform().borrow_mut().set_matrix(mat);
}

pub fn renderware_type_one_matrix(from: &AnimKeyFrame, to: &AnimKeyFrame, weight: f32) -> Mat44 {
    let a = from.rotation;
    let b = to.rotation;
    let dot = a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w;
    let (wa, wb) = if dot.abs() >= 0.999 {
        (1.0 - weight, weight)
    } else {
        let angle = hanim_acos(dot.abs());
        let inv_sin = 1.0 / hanim_sin(angle);
        (
            hanim_sin((1.0 - weight) * angle) * inv_sin,
            hanim_sin(weight * angle) * inv_sin,
        )
    };
    let wb = if dot < 0.0 { -wb } else { wb };
    let x = wa * a.x + wb * b.x;
    let y = wa * a.y + wb * b.y;
    let z = wa * a.z + wb * b.z;
    let w = wa * a.w + wb * b.w;
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    let xy = x * y;
    let xz = x * z;
    let yz = y * z;
    let wx = w * x;
    let wy = w * y;
    let wz = w * z;
    // Type 1 applies the raw interpolant, including its non-unit length.
    let mut matrix = Mat44::new_identity();
    matrix[0] = [
        1.0 - 2.0 * (yy + zz),
        2.0 * (xy - wz),
        2.0 * (xz + wy),
        from.position.x + (to.position.x - from.position.x) * weight,
    ];
    matrix[1] = [
        2.0 * (xy + wz),
        1.0 - 2.0 * (xx + zz),
        2.0 * (yz - wx),
        from.position.y + (to.position.y - from.position.y) * weight,
    ];
    matrix[2] = [
        2.0 * (xz - wy),
        2.0 * (yz + wx),
        1.0 - 2.0 * (xx + yy),
        from.position.z + (to.position.z - from.position.z) * weight,
    ];
    matrix
}

fn hanim_acos(dot: f32) -> f32 {
    // The type-1 interpolator uses the positive half of the acos kernel.
    if dot <= f32::from_bits(0x2300_0000) {
        return std::f32::consts::FRAC_PI_2;
    }
    let t = if dot < 0.5 {
        dot * dot
    } else {
        (1.0 - dot) * 0.5
    };
    let p = (3.479_331e-5 * t + 0.000_791_535) * t - 0.040_055_536;
    let p = (p * t + 0.201_212_53) * t - 0.325_565_81;
    let p = (p * t + 0.166_666_67) * t;
    let q = (((0.077_038_154 * t - 0.688_283_98) * t + 2.020_945_8) * t - 2.403_395) * t + 1.0;
    let r = p / q;
    if dot < 0.5 {
        let half_pi_high = f32::from_bits(0x3fc9_0fda);
        half_pi_high - (dot - (7.549_789_4e-8 - r * dot))
    } else {
        let s = crate::math::renderware_sqrt(t);
        let high = f32::from_bits(s.to_bits() & !0xfff);
        let correction = (t - high * high) / (high + s);
        ((r * s + correction) + high) * 2.0
    }
}

fn hanim_sin(x: f32) -> f32 {
    let z = x * x;
    let p = (1.589_691e-10 * z - 2.505_076e-8) * z + 2.755_731_4e-6;
    let p = ((p * z - 0.000_198_412_7) * z + 0.008_333_334) * z - 0.166_666_67;
    p * (z * x) + x
}

impl HAnimBoneProps {
    pub fn update(&mut self, entity: ComRc<IEntity>, delta_sec: f32) {
        // `clear_animation` installs an empty track, and some shipped
        // animations carry fewer tracks than the armature has bones.
        // A bone with no keys simply keeps whatever pose it has.
        if self.frames.is_empty() {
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

        if self.renderware_type_one {
            let (mut from, to, mut weight) = sample_frames(&self.frames, self.last_time);
            // RenderWare continues to evaluate the final segment at the endpoint.
            if from == to && from > 0 && self.frames[from - 1].timestamp < self.frames[to].timestamp
            {
                from -= 1;
                weight = 1.0;
            }
            let mut matrix =
                renderware_type_one_matrix(&self.frames[from], &self.frames[to], weight);
            if let Some(offset) = &self.local_rotation_offset {
                matrix.multiply(offset);
            }
            entity.transform().borrow_mut().set_matrix(matrix);
        } else if let Some(pose) = sample_pose(&self.frames, self.last_time) {
            publish_pose(&entity, &pose, self.local_rotation_offset.as_ref());
        }
    }
}

impl HAnimBoneComponent {
    pub(super) fn use_renderware_type_one(&self) {
        self.props.borrow_mut().renderware_type_one = true;
    }

    pub(super) fn set_renderware_frame_clock(&self, enabled: bool) {
        self.armature_clock.set(enabled);
        self.props.borrow_mut().renderware_type_one = enabled;
    }

    pub(super) fn sample_at(&self, time: f32) {
        let mut props = self.props.borrow_mut();
        props.last_time = time;
        props.update(self.entity.clone(), 0.);
    }

    pub(super) fn start_pose(&self) -> Option<AnimKeyFrame> {
        sample_pose(&self.props.borrow().frames, 0.)
    }

    pub(super) fn publish_blended_pose(&self, from: &AnimKeyFrame, to: &AnimKeyFrame, weight: f32) {
        publish_pose(
            &self.entity,
            &blend_pose(from, to, weight),
            self.props.borrow().local_rotation_offset.as_ref(),
        );
    }

    pub fn new(entity: ComRc<IEntity>, id: u32) -> Self {
        Self {
            entity,
            id,
            armature_clock: Cell::new(false),
            props: RefCell::new(HAnimBoneProps {
                bond_pose: Mat44::new_identity(),
                local_rotation_offset: None,
                frames: vec![],
                last_time: 0.,
                max_time: 0.,
                renderware_type_one: false,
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
    pub fn set_local_rotation_offset(&self, rotation: Mat44) {
        self.props.borrow_mut().local_rotation_offset = Some(rotation);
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
        props.frames = keyframes;
    }

    /// Snap the bone back to its first keyframe (`t = 0.0`) and clear
    /// its track so engine-ticked frame-driven props freeze at frame 0
    /// instead of replaying on the next frame.
    pub fn reset_to_start_and_clear(&self) {
        let mut props = self.props.borrow_mut();
        if !props.frames.is_empty() {
            props.last_time = 0.;
            props.update(self.entity.clone(), 0.);
            props.frames.clear();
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
        if self.armature_clock.get() || self.props.borrow().frames.is_empty() {
            return;
        }

        self.props
            .borrow_mut()
            .update(self.entity.clone(), delta_sec);
    }
}
