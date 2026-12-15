use std::{
    cell::{Cell, RefCell, RefMut},
    rc::Rc,
};

use crosscom::ComRc;
use serde::Serialize;

use crate::{
    comdef::{
        IAnimationEventObserver, IArmatureComponent, IArmatureComponentImpl, IComponentImpl,
        IEntity, IHAnimBoneComponent, IHAnimBoneComponentImpl, ISkinnedMeshComponentImpl,
    },
    math::{Mat44, Quaternion, Transform, Vec3},
    rendering::{ComponentFactory, VertexBuffer, VertexComponents},
};

use super::{
    Geometry,
    event::{AnimationEvent, AnimationEventManager},
};
use crate::comdef::IEntityExt;

pub struct SkinnedMeshComponent {
    entity: ComRc<IEntity>,
    component_factory: Rc<dyn ComponentFactory>,
    geometry: Geometry,
    armature: ComRc<IArmatureComponent>,
    bones: Vec<ComRc<IEntity>>,
    v_bone_id: Vec<[usize; 4]>,
    v_weights: Vec<[f32; 4]>,
    bond_poses: Vec<Mat44>,
    model_sphere_center: Cell<Option<[f32; 3]>>,
    camera_clip_distance: Cell<Option<f32>>,
}

#[derive(Debug, Copy, Clone, PartialEq)]
pub enum AnimationState {
    NoAnimation,
    Playing,
    Paused,
    Stopped,
}

#[derive(Debug, Copy, Clone, Serialize)]
pub struct AnimKeyFrame {
    pub rotation: Quaternion,
    pub position: Vec3,
    pub timestamp: f32,
}

impl SkinnedMeshComponent {
    pub fn new(
        entity: ComRc<IEntity>,
        component_factory: Rc<dyn ComponentFactory>,
        geometry: Geometry,
        armature: ComRc<IArmatureComponent>,
        v_bone_id: Vec<[usize; 4]>,
        v_weights: Vec<[f32; 4]>,
        bond_poses: Vec<Mat44>,
    ) -> Self {
        let bones = armature.bones();
        Self {
            entity,
            component_factory,
            geometry,
            armature,
            bones,
            bond_poses,
            v_bone_id,
            v_weights,
            model_sphere_center: Cell::new(None),
            camera_clip_distance: Cell::new(None),
        }
    }

    pub fn set_model_sphere_center(&self, center: [f32; 3]) {
        self.model_sphere_center.set(Some(center));
    }

    pub fn enable_bind_pose_camera_clip(&self, distance: f32) -> bool {
        let Some(center) = self.model_sphere_center.get() else {
            return false;
        };
        if self.armature.animation_state() != AnimationState::NoAnimation
            || !self.component_factory.supports_camera_clip()
            || !center.iter().all(|value| value.is_finite())
            || !distance.is_finite()
            || distance < 0.
            || self.geometry.material.program() != crate::rendering::ShaderProgram::TexturedNoLight
        {
            return false;
        }
        self.camera_clip_distance.set(Some(distance));
        if let Some(rendering) = self.entity.get_rendering_component() {
            for object in rendering.render_objects() {
                if !object.as_dyn().set_camera_clip(Some((center, distance))) {
                    self.disable_camera_clip();
                    return false;
                }
            }
        }
        true
    }

    pub fn disable_camera_clip(&self) {
        self.camera_clip_distance.set(None);
        if let Some(rendering) = self.entity.get_rendering_component() {
            for object in rendering.render_objects() {
                object.as_dyn().set_camera_clip(None);
            }
        }
    }

    fn load_geometries(&self) {
        let mut objects = vec![];

        let ro = self.component_factory.create_render_object(
            self.geometry.vertices.clone(),
            self.geometry.indices.clone(),
            &self.geometry.material,
            true,
        );
        if let Some(distance) = self.camera_clip_distance.get() {
            ro.as_dyn()
                .set_camera_clip(Some((self.model_sphere_center.get().unwrap(), distance)));
        }

        objects.push(ro);

        let component = self.component_factory.create_rendering_component(objects);
        self.entity
            .set_rendering_component(Some(Rc::new(component)));
    }

    fn update_vertex_buffer(&self, mut vertex_buffer: RefMut<VertexBuffer>) {
        // When there are no bones (e.g. a degenerate/test armature), fall back
        // to copying the raw mesh-space vertices through unchanged.
        if self.bones.is_empty() {
            for i in 0..vertex_buffer.count() {
                let v = *self.geometry.vertices.position(i).unwrap();
                vertex_buffer.set_component(i, VertexComponents::POSITION, |p: &mut Vec3| {
                    *p = v;
                });
                if let Some(normal) = self.geometry.vertices.normal(i) {
                    vertex_buffer
                        .set_component(i, VertexComponents::NORMAL, |n: &mut Vec3| *n = *normal);
                }
                if let Some(tangent) = self.geometry.vertices.tangent(i) {
                    vertex_buffer
                        .set_component(i, VertexComponents::TANGENT, |t: &mut Vec3| *t = *tangent);
                }
            }
            return;
        }

        // Precompute `skin = world_transform * bond_pose` for each bone
        // once per frame. This is the linear-blend-skinning matrix applied
        // to mesh-space vertices. Even in `NoAnimation` bind pose, `root_bone`
        // holds its authored rest transforms, so `world * bond_pose` maps
        // frame-local vertices cleanly into clump/hierarchy-root space.
        let skin_mats: Vec<Mat44> = self
            .bond_poses
            .iter()
            .zip(self.bones.iter())
            .map(|(bond_pose, bone)| {
                let world = bone.world_transform().matrix().clone();
                Mat44::multiplied(&world, &bond_pose)
            })
            .collect();

        for i in 0..vertex_buffer.count() {
            let v = self.geometry.vertices.position(i).unwrap();
            let ids = &self.v_bone_id[i];
            let weights = &self.v_weights[i];

            let mut blended = Vec3::new(0., 0., 0.);
            let mut blended_normal = Vec3::new(0., 0., 0.);
            let mut blended_tangent = Vec3::new(0., 0., 0.);
            let mut total_weight = 0.0f32;
            for k in 0..4 {
                let w = weights[k];
                if w == 0.0 {
                    continue;
                }
                let bone_id = ids[k];
                if bone_id >= skin_mats.len() {
                    continue;
                }
                let contrib = Vec3::crossed_mat(v, &skin_mats[bone_id]);
                blended = Vec3::add(&blended, &Vec3::scalar_mul(w, &contrib));
                if let Some(normal) = self.geometry.vertices.normal(i) {
                    let normal_contrib = transform_normal(normal, &skin_mats[bone_id]);
                    blended_normal =
                        Vec3::add(&blended_normal, &Vec3::scalar_mul(w, &normal_contrib));
                }
                if let Some(tangent) = self.geometry.vertices.tangent(i) {
                    let tangent_contrib = transform_normal(tangent, &skin_mats[bone_id]);
                    blended_tangent =
                        Vec3::add(&blended_tangent, &Vec3::scalar_mul(w, &tangent_contrib));
                }
                total_weight += w;
            }

            // Fall back to the first influence when all weights are zero
            // (e.g. weights stripped by the loader or a degenerate vertex);
            // keeps the vertex anchored to a bone rather than the origin.
            let final_v = if total_weight > 0.0 {
                if (total_weight - 1.0).abs() > 1e-4 {
                    Vec3::scalar_mul(1.0 / total_weight, &blended)
                } else {
                    blended
                }
            } else {
                let bone_id = ids[0];
                if bone_id < skin_mats.len() {
                    Vec3::crossed_mat(v, &skin_mats[bone_id])
                } else {
                    *v
                }
            };

            vertex_buffer.set_component(i, VertexComponents::POSITION, |p: &mut Vec3| {
                *p = final_v;
            });
            if self.geometry.vertices.normal(i).is_some() {
                let final_normal = if total_weight > 0.0 {
                    let normal = if (total_weight - 1.0).abs() > 1e-4 {
                        Vec3::scalar_mul(1.0 / total_weight, &blended_normal)
                    } else {
                        blended_normal
                    };
                    normalize_or(normal, *self.geometry.vertices.normal(i).unwrap())
                } else {
                    let bone_id = ids[0];
                    let normal = if bone_id < skin_mats.len() {
                        transform_normal(
                            self.geometry.vertices.normal(i).unwrap(),
                            &skin_mats[bone_id],
                        )
                    } else {
                        *self.geometry.vertices.normal(i).unwrap()
                    };
                    normalize_or(normal, *self.geometry.vertices.normal(i).unwrap())
                };
                vertex_buffer.set_component(i, VertexComponents::NORMAL, |n: &mut Vec3| {
                    *n = final_normal
                });
            }
            if self.geometry.vertices.tangent(i).is_some() {
                let final_tangent = if total_weight > 0.0 {
                    let tangent = if (total_weight - 1.0).abs() > 1e-4 {
                        Vec3::scalar_mul(1.0 / total_weight, &blended_tangent)
                    } else {
                        blended_tangent
                    };
                    normalize_or(tangent, *self.geometry.vertices.tangent(i).unwrap())
                } else {
                    let bone_id = ids[0];
                    let tangent = if bone_id < skin_mats.len() {
                        transform_normal(
                            self.geometry.vertices.tangent(i).unwrap(),
                            &skin_mats[bone_id],
                        )
                    } else {
                        *self.geometry.vertices.tangent(i).unwrap()
                    };
                    normalize_or(tangent, *self.geometry.vertices.tangent(i).unwrap())
                };
                vertex_buffer.set_component(i, VertexComponents::TANGENT, |t: &mut Vec3| {
                    *t = final_tangent
                });
            }
        }
    }
}

fn transform_normal(normal: &Vec3, matrix: &Mat44) -> Vec3 {
    Vec3::new(
        normal.x * matrix[0][0] + normal.y * matrix[0][1] + normal.z * matrix[0][2],
        normal.x * matrix[1][0] + normal.y * matrix[1][1] + normal.z * matrix[1][2],
        normal.x * matrix[2][0] + normal.y * matrix[2][1] + normal.z * matrix[2][2],
    )
}

fn normalize_or(vector: Vec3, fallback: Vec3) -> Vec3 {
    let length = (vector.x * vector.x + vector.y * vector.y + vector.z * vector.z).sqrt();
    if length > 1.0e-6 {
        Vec3::scalar_mul(1.0 / length, &vector)
    } else {
        fallback
    }
}

ComObject_SkinnedMeshComponent!(super::SkinnedMeshComponent);

impl ISkinnedMeshComponentImpl for SkinnedMeshComponent {}

impl IComponentImpl for SkinnedMeshComponent {
    fn on_loading(&self) {
        self.load_geometries();
    }

    fn on_unloading(&self) {}

    fn on_updating(&self, delta_sec: f32) {
        if self.camera_clip_distance.get().is_some()
            && self.armature.animation_state() != AnimationState::NoAnimation
        {
            self.disable_camera_clip();
        }
        let rc = self.entity.get_rendering_component().unwrap();
        let objects = rc.render_objects();

        if objects.len() > 0 {
            let ro = objects[0].as_dyn();
            ro.update_vertices(&|vb: RefMut<VertexBuffer>| {
                self.update_vertex_buffer(vb);
            });
        }
    }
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

pub struct HAnimBoneComponent {
    entity: ComRc<IEntity>,
    // Stable bone id from the source asset, kept for diagnostics and future
    // lookup use even though no current path reads it.
    #[allow(dead_code)]
    id: u32,
    props: RefCell<HAnimBoneProps>,
}

ComObject_HAnimBoneComponent!(super::HAnimBoneComponent);

struct HAnimBoneProps {
    bond_pose: Mat44,
    frames: Vec<AnimKeyFrame>,
    last_time: f32,
    max_time: f32,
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
fn sample_frames(frames: &[AnimKeyFrame], time: f32) -> (usize, usize, f32) {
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

        let (from_index, next_frame_index, pct) = sample_frames(&self.frames, self.last_time);

        let rotation = Quaternion::slerp(
            &self.frames[from_index].rotation,
            &self.frames[next_frame_index].rotation,
            pct,
        );

        let position = Vec3::lerp(
            &self.frames[from_index].position,
            &self.frames[next_frame_index].position,
            pct,
        );

        let mut frame_mat = rotation.to_rotate_matrix();
        frame_mat[0][3] = position.x;
        frame_mat[1][3] = position.y;
        frame_mat[2][3] = position.z;

        let b = entity.transform();
        b.borrow_mut().set_matrix(frame_mat);
    }
}

impl HAnimBoneComponent {
    pub fn new(entity: ComRc<IEntity>, id: u32) -> Self {
        Self {
            entity,
            id,
            props: RefCell::new(HAnimBoneProps {
                bond_pose: Mat44::new_identity(),
                frames: vec![],
                last_time: 0.,
                max_time: 0.,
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
    fn set_keyframes(&self, keyframes: Vec<AnimKeyFrame>);
    fn set_bond_pose(&self, matrix: Mat44);
    fn bond_pose(&self) -> Mat44;
}

impl IHAnimBoneComponentExt for ComRc<crate::comdef::IHAnimBoneComponent> {
    fn set_keyframes(&self, keyframes: Vec<AnimKeyFrame>) {
        self.inner::<HAnimBoneComponent>().set_keyframes(keyframes)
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
        if self.props.borrow().frames.is_empty() {
            return;
        }

        self.props
            .borrow_mut()
            .update(self.entity.clone(), delta_sec);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{Quaternion, Vec3};

    fn kf(timestamp: f32) -> AnimKeyFrame {
        AnimKeyFrame {
            rotation: Quaternion::new(0., 0., 0., 1.),
            position: Vec3::new(0., 0., 0.),
            timestamp,
        }
    }

    /// An empty track must not index out of bounds: `clear_animation`
    /// installs one on every bone, and it used to abort the process
    /// (the panic could not unwind through the COM thunk).
    #[test]
    fn sample_frames_tolerates_an_empty_track() {
        assert_eq!(sample_frames(&[], 1.5), (0, 0, 0.));
    }

    #[test]
    fn skin_matrix_rotates_normals_without_translation() {
        let mut matrix = Mat44::new_identity();
        matrix[0][0] = 0.0;
        matrix[0][1] = -1.0;
        matrix[1][0] = 1.0;
        matrix[1][1] = 0.0;
        matrix[0][3] = 200.0;
        matrix[1][3] = -50.0;

        let normal = transform_normal(&Vec3::new(1.0, 0.0, 0.0), &matrix);
        assert!((normal.x - 0.0).abs() < 1e-6);
        assert!((normal.y - 1.0).abs() < 1e-6);
        assert!((normal.z - 0.0).abs() < 1e-6);
    }

    #[test]
    fn normalize_or_uses_bind_normal_for_degenerate_blend() {
        let fallback = Vec3::new(0.0, 1.0, 0.0);
        let normal = normalize_or(Vec3::new(0.0, 0.0, 0.0), fallback);
        assert!((normal.y - 1.0).abs() < 1e-6);
    }

    #[test]
    fn sample_picks_segment_at_or_before_time() {
        let frames = vec![kf(0.), kf(0.1), kf(0.2), kf(0.3)];
        // 0.15 sits in the [0.1, 0.2] segment, half-way through.
        let (from, next, pct) = sample_frames(&frames, 0.15);
        assert_eq!((from, next), (1, 2));
        assert!((pct - 0.5).abs() < 1e-6, "pct = {pct}");
    }

    #[test]
    fn sample_pct_uses_segment_duration_not_abs_timestamp() {
        // Non-uniform spacing: a 0.4-wide segment between 0.6 and 1.0.
        let frames = vec![kf(0.), kf(0.6), kf(1.0)];
        let (from, next, pct) = sample_frames(&frames, 0.8);
        assert_eq!((from, next), (1, 2));
        // (0.8 - 0.6) / (1.0 - 0.6) = 0.5, not 0.8 / 1.0.
        assert!((pct - 0.5).abs() < 1e-6, "pct = {pct}");
    }

    #[test]
    fn sample_clamps_at_and_past_end() {
        let frames = vec![kf(0.), kf(0.1), kf(0.2)];
        let (from, next, pct) = sample_frames(&frames, 0.2);
        assert_eq!((from, next), (2, 2));
        assert_eq!(pct, 0.0);

        // Past the end (would only happen transiently) still clamps, never
        // extrapolates.
        let (from, next, pct) = sample_frames(&frames, 5.0);
        assert_eq!((from, next), (2, 2));
        assert_eq!(pct, 0.0);
    }

    #[test]
    fn sample_before_first_keyframe_holds_first() {
        let frames = vec![kf(0.5), kf(1.0)];
        let (from, next, pct) = sample_frames(&frames, 0.0);
        assert_eq!((from, next), (0, 1));
        assert_eq!(pct, 0.0);
    }

    #[test]
    fn sample_single_keyframe_holds() {
        let frames = vec![kf(0.)];
        let (from, next, pct) = sample_frames(&frames, 1.0);
        assert_eq!((from, next), (0, 0));
        assert_eq!(pct, 0.0);
    }

    #[test]
    fn bones_of_different_length_stay_in_phase() {
        // Two bones, different keyframe durations. At the same shared clock
        // time they must agree on phase: the longer bone keeps interpolating
        // while the shorter one holds its final pose, rather than wrapping and
        // desyncing (the "broken into parts" bug).
        let long = vec![kf(0.), kf(0.2), kf(0.4)];
        let short = vec![kf(0.), kf(0.2)];

        let t = 0.3;
        let (lf, ln, lpct) = sample_frames(&long, t);
        assert_eq!((lf, ln), (1, 2));
        assert!((lpct - 0.5).abs() < 1e-6);

        // Shorter bone is past its last keyframe: holds, never wraps to 0.
        let (sf, sn, spct) = sample_frames(&short, t);
        assert_eq!((sf, sn), (1, 1));
        assert_eq!(spct, 0.0);
    }

    #[test]
    fn armature_initializes_bind_pose_world_transforms_and_mirrors_frames() {
        use crate::comdef::IComponent;
        use crate::scene::CoreEntity;

        let parent = CoreEntity::create("actor".to_string(), true);
        let root_bone = CoreEntity::create("root_bone".to_string(), false);
        let child_bone = CoreEntity::create("child_bone".to_string(), false);
        let mirror_frame = CoreEntity::create("child_frame".to_string(), true);

        let mut bind_mat = Mat44::new_identity();
        bind_mat[1][3] = 24.0;
        child_bone.transform().borrow_mut().set_matrix(bind_mat);
        root_bone.attach(child_bone.clone());

        for (id, bone) in [(1u32, root_bone.clone()), (2u32, child_bone.clone())] {
            let comp = ComRc::<IComponent>::from_object(HAnimBoneComponent::new(bone.clone(), id));
            bone.add_component(IHAnimBoneComponent::uuid(), comp);
        }

        let armature = ComRc::<IArmatureComponent>::from_object(ArmatureComponent::new(
            parent,
            root_bone.clone(),
            vec![root_bone, child_bone.clone()],
        ));

        // Even before any animation plays (`NoAnimation`), `ArmatureComponent::new`
        // must have computed bind-pose world transforms on the bone hierarchy.
        let bind_world_y = child_bone.world_transform().matrix()[1][3];
        assert!(
            (bind_world_y - 24.0).abs() < 1e-5,
            "expected bind world y=24.0, got {bind_world_y}"
        );

        // Mirror animated bone local transform onto the scene-graph frame entity.
        armature.set_frame_mirrors(vec![(child_bone.clone(), mirror_frame.clone())]);
        let root_track = vec![kf(0.0), kf(1.0)];
        let child_track = vec![
            AnimKeyFrame {
                rotation: Quaternion::new(0., 0., 0., 1.),
                position: Vec3::new(0., 24., 0.),
                timestamp: 0.0,
            },
            AnimKeyFrame {
                rotation: Quaternion::new(0., 0., 0., 1.),
                position: Vec3::new(5., 30., -2.),
                timestamp: 1.0,
            },
        ];
        armature.set_animation(vec![root_track, child_track], vec![]);
        armature
            .query_interface::<IComponent>()
            .unwrap()
            .on_updating(0.5);

        let mirrored = mirror_frame.transform().borrow().matrix().clone();
        assert!((mirrored[0][3] - 2.5).abs() < 1e-4, "x={}", mirrored[0][3]);
        assert!((mirrored[1][3] - 27.0).abs() < 1e-4, "y={}", mirrored[1][3]);
        assert!((mirrored[2][3] - -1.0).abs() < 1e-4, "z={}", mirrored[2][3]);
    }
}
