use std::{
    cell::{Cell, RefCell, RefMut},
    collections::BTreeMap,
    rc::Rc,
};

use crosscom::ComRc;
use serde::Serialize;

use crate::{
    comdef::{IArmatureComponent, IComponentImpl, IEntity, IEntityExt, ISkinnedMeshComponentImpl},
    math::{BoundingSphere, Mat44, Quaternion, Vec3},
    rendering::{ComponentFactory, MaterialDef, VertexBuffer, VertexComponents},
};

use super::Geometry;
pub use super::armature::{ArmatureComponent, IArmatureComponentExt};
pub use super::hanim_bone::{HAnimBoneComponent, IHAnimBoneComponentExt};

pub struct SkinnedMeshComponent {
    entity: ComRc<IEntity>,
    component_factory: Rc<dyn ComponentFactory>,
    geometries: Vec<Geometry>,
    material_overrides: RefCell<BTreeMap<usize, MaterialDef>>,
    armature: ComRc<IArmatureComponent>,
    bones: Vec<ComRc<IEntity>>,
    v_bone_id: Vec<[usize; 4]>,
    v_weights: Vec<[f32; 4]>,
    bond_poses: Vec<Mat44>,
    first_joint_shadows: bool,
    skin_mats_cache: RefCell<Vec<SkinMatrix>>,
    last_skin_mats: RefCell<Vec<SkinMatrix>>,
    skinned_once: Cell<bool>,
    model_sphere: Cell<Option<BoundingSphere>>,
    camera_clip_distance: Cell<Option<f32>>,
    color_override: Cell<Option<[u8; 4]>>,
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
        Self::new_atomic(
            entity,
            component_factory,
            vec![geometry],
            armature,
            v_bone_id,
            v_weights,
            bond_poses,
        )
    }

    pub fn new_atomic(
        entity: ComRc<IEntity>,
        component_factory: Rc<dyn ComponentFactory>,
        geometries: Vec<Geometry>,
        armature: ComRc<IArmatureComponent>,
        v_bone_id: Vec<[usize; 4]>,
        v_weights: Vec<[f32; 4]>,
        bond_poses: Vec<Mat44>,
    ) -> Self {
        let bones = armature.bones();
        let bone_count = bond_poses.len().min(bones.len());
        Self {
            entity,
            component_factory,
            geometries,
            material_overrides: RefCell::new(BTreeMap::new()),
            armature,
            bones,
            bond_poses,
            v_bone_id,
            v_weights,
            first_joint_shadows: false,
            skin_mats_cache: RefCell::new(Vec::with_capacity(bone_count)),
            last_skin_mats: RefCell::new(Vec::with_capacity(bone_count)),
            skinned_once: Cell::new(false),
            model_sphere: Cell::new(None),
            camera_clip_distance: Cell::new(None),
            color_override: Cell::new(None),
        }
    }

    pub fn with_first_joint_shadows(mut self, enabled: bool) -> Self {
        self.first_joint_shadows = enabled;
        self
    }

    pub fn get_geometries(&self) -> &[Geometry] {
        &self.geometries
    }

    pub fn override_material(&self, index: usize, material: MaterialDef) {
        assert!(index < self.geometries.len());
        self.material_overrides.borrow_mut().insert(index, material);
        if self.entity.get_rendering_component().is_some() {
            self.load_geometries();
            self.on_updating(0.0);
        }
    }

    pub fn supports_color_override(&self) -> bool {
        self.geometries.iter().all(|geometry| {
            self.component_factory
                .supports_color_override(&geometry.material)
        })
    }

    pub fn color_override(&self) -> Option<[u8; 4]> {
        self.color_override.get()
    }

    pub fn set_color_override(&self, color: Option<[u8; 4]>) -> bool {
        if color.is_some() && !self.supports_color_override() {
            return false;
        }
        if let Some(rendering) = self.entity.get_rendering_component() {
            for (index, object) in rendering.render_objects().iter().enumerate() {
                if !object.as_dyn().set_color_override(color) {
                    for previous in &rendering.render_objects()[..index] {
                        previous
                            .as_dyn()
                            .set_color_override(self.color_override.get());
                    }
                    return false;
                }
            }
        }
        self.color_override.set(color);
        true
    }

    pub fn set_model_sphere(&self, sphere: BoundingSphere) {
        self.model_sphere.set(Some(sphere));
    }

    pub fn model_sphere(&self) -> Option<BoundingSphere> {
        self.model_sphere.get()
    }

    pub fn enable_bind_pose_camera_clip(&self, distance: f32) -> bool {
        let Some(sphere) = self.model_sphere() else {
            return false;
        };
        let center = sphere.center;
        if self.armature.animation_state() != AnimationState::NoAnimation
            || !self.component_factory.supports_camera_clip()
            || !center.iter().all(|value| value.is_finite())
            || !distance.is_finite()
            || distance < 0.
            || self.geometries.iter().any(|geometry| {
                geometry.material.program() != &crate::rendering::TEXTURED_NO_LIGHT_PROGRAM
            })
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

    pub fn camera_clip_distance(&self) -> Option<f32> {
        self.camera_clip_distance.get()
    }

    pub fn update_camera_clip_distance(&self, distance: f32) -> bool {
        if self.camera_clip_distance.get().is_none() || !distance.is_finite() || distance < 0. {
            return false;
        }
        self.enable_bind_pose_camera_clip(distance)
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
        self.skinned_once.set(false);
        let material_overrides = self.material_overrides.borrow();
        let objects = self
            .geometries
            .iter()
            .enumerate()
            .map(|(index, geometry)| {
                let material = material_overrides.get(&index).unwrap_or(&geometry.material);
                let ro = self.component_factory.create_render_object(
                    geometry.vertices.clone(),
                    geometry.indices.clone(),
                    material,
                    true,
                );
                if !ro.as_dyn().set_color_override(self.color_override.get()) {
                    log::warn!("Skinned mesh backend rejected model color");
                }
                if let Some(distance) = self.camera_clip_distance.get() {
                    ro.as_dyn()
                        .set_camera_clip(Some((self.model_sphere().unwrap().center, distance)));
                }
                ro
            })
            .collect();

        let component = self.component_factory.create_rendering_component(objects);
        self.entity
            .set_rendering_component(Some(Rc::new(component)));
    }

    fn compute_skin_mats(&self, out: &mut Vec<SkinMatrix>) {
        out.clear();
        for (bond_pose, bone) in self.bond_poses.iter().zip(self.bones.iter()) {
            let world = bone.world_transform();
            out.push(SkinMatrix::new(Mat44::multiplied(
                world.matrix(),
                bond_pose,
            )));
        }
    }

    fn update_vertex_buffer(
        &self,
        mut vertex_buffer: RefMut<VertexBuffer>,
        geometry: &Geometry,
        skin_mats: &[SkinMatrix],
    ) {
        let source = &geometry.vertices;
        // When there are no bones (e.g. a degenerate/test armature), fall back
        // to copying the raw mesh-space vertices through unchanged.
        if self.bones.is_empty() {
            for i in 0..vertex_buffer.count() {
                let v = *source.position(i).unwrap();
                vertex_buffer.set_component(i, VertexComponents::POSITION, |p: &mut Vec3| {
                    *p = v;
                });
                if let Some(normal) = source.normal(i) {
                    vertex_buffer
                        .set_component(i, VertexComponents::NORMAL, |n: &mut Vec3| *n = *normal);
                }
                if let Some(tangent) = source.tangent(i) {
                    vertex_buffer
                        .set_component(i, VertexComponents::TANGENT, |t: &mut Vec3| *t = *tangent);
                }
            }

            return;
        }

        for i in 0..vertex_buffer.count() {
            let v = source.position(i).unwrap();
            let source_normal = source.normal(i);
            let source_tangent = source.tangent(i);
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
                let Some(matrix) = skin_mats.get(ids[k]) else {
                    continue;
                };
                accumulate(&mut blended, w, matrix.position(v));
                if let Some(normal) = source_normal {
                    accumulate(&mut blended_normal, w, matrix.direction(normal));
                }
                if let Some(tangent) = source_tangent {
                    accumulate(&mut blended_tangent, w, matrix.direction(tangent));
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
                skin_mats
                    .get(ids[0])
                    .map_or(*v, |matrix| matrix.position(v))
            };

            vertex_buffer.set_component(i, VertexComponents::POSITION, |p: &mut Vec3| {
                *p = final_v;
            });
            if let Some(source_normal) = source_normal {
                let final_normal = if total_weight > 0.0 {
                    let normal = if (total_weight - 1.0).abs() > 1e-4 {
                        Vec3::scalar_mul(1.0 / total_weight, &blended_normal)
                    } else {
                        blended_normal
                    };
                    normalize_or(normal, *source_normal)
                } else {
                    let bone_id = ids[0];
                    let normal = skin_mats
                        .get(bone_id)
                        .map_or(*source_normal, |matrix| matrix.direction(source_normal));
                    normalize_or(normal, *source_normal)
                };
                vertex_buffer.set_component(i, VertexComponents::NORMAL, |n: &mut Vec3| {
                    *n = final_normal
                });
            }
            if let Some(source_tangent) = source_tangent {
                let final_tangent = if total_weight > 0.0 {
                    let tangent = if (total_weight - 1.0).abs() > 1e-4 {
                        Vec3::scalar_mul(1.0 / total_weight, &blended_tangent)
                    } else {
                        blended_tangent
                    };
                    normalize_or(tangent, *source_tangent)
                } else {
                    let bone_id = ids[0];
                    let tangent = skin_mats
                        .get(bone_id)
                        .map_or(*source_tangent, |matrix| matrix.direction(source_tangent));
                    normalize_or(tangent, *source_tangent)
                };
                vertex_buffer.set_component(i, VertexComponents::TANGENT, |t: &mut Vec3| {
                    *t = final_tangent
                });
            }
        }
    }
}

#[derive(Clone, Copy)]
struct SkinMatrix {
    matrix: Mat44,
    position_divisor: f32,
}

impl SkinMatrix {
    fn new(matrix: Mat44) -> Self {
        let [a, b, c, d] = matrix.floats()[3];
        let w = a + b + c + d;
        Self {
            matrix,
            position_divisor: if w == 0.0 { 1.0 } else { w },
        }
    }

    fn position(&self, v: &Vec3) -> Vec3 {
        let [x, y, z, _] = self.matrix.floats();
        let w = self.position_divisor;
        Vec3::new(
            (v.x * x[0] + v.y * x[1] + v.z * x[2] + x[3]) / w,
            (v.x * y[0] + v.y * y[1] + v.z * y[2] + y[3]) / w,
            (v.x * z[0] + v.y * z[1] + v.z * z[2] + z[3]) / w,
        )
    }

    fn direction(&self, v: &Vec3) -> Vec3 {
        let [x, y, z, _] = self.matrix.floats();
        Vec3::new(
            v.x * x[0] + v.y * x[1] + v.z * x[2],
            v.x * y[0] + v.y * y[1] + v.z * y[2],
            v.x * z[0] + v.y * z[1] + v.z * z[2],
        )
    }
}

fn update_first_joint_positions(
    vertices: &mut VertexBuffer,
    source: &VertexBuffer,
    bone_ids: &[[usize; 4]],
    skin_mats: &[SkinMatrix],
) {
    for (i, ids) in bone_ids[..vertices.count()].iter().enumerate() {
        let point = source.position(i).unwrap();
        let posed = skin_mats
            .get(ids[0])
            .map_or(*point, |matrix| matrix.position(point));
        vertices.set_component(i, VertexComponents::POSITION, |p: &mut Vec3| *p = posed);
    }
}

fn accumulate(target: &mut Vec3, weight: f32, value: Vec3) {
    target.x += weight * value.x;
    target.y += weight * value.y;
    target.z += weight * value.z;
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

    fn on_updating(&self, _delta_sec: f32) {
        let _timer = crate::perf::timer("mesh.skin_update_ns");
        if self.camera_clip_distance.get().is_some()
            && self.armature.animation_state() != AnimationState::NoAnimation
        {
            self.disable_camera_clip();
        }
        let rc = self.entity.get_rendering_component().unwrap();
        let objects = rc.render_objects();

        if objects.is_empty() {
            return;
        }

        if self.bones.is_empty() {
            if self.skinned_once.get() {
                return;
            }
            for (object, geometry) in objects.iter().zip(&self.geometries) {
                object.as_dyn().update_vertices(&|vb| {
                    self.update_vertex_buffer(vb, geometry, &[]);
                });
            }
            self.skinned_once.set(true);
            return;
        }

        let mut skin_mats = self.skin_mats_cache.borrow_mut();
        self.compute_skin_mats(&mut skin_mats);
        {
            let last = self.last_skin_mats.borrow();
            if self.skinned_once.get()
                && skin_mats.len() == last.len()
                && skin_mats
                    .iter()
                    .zip(last.iter())
                    .all(|(a, b)| a.matrix.floats() == b.matrix.floats())
            {
                return;
            }
        }

        for (object, geometry) in objects.iter().zip(&self.geometries) {
            object.as_dyn().update_vertices(&|vb| {
                self.update_vertex_buffer(vb, geometry, &skin_mats);
            });
            if self.first_joint_shadows
                && geometry.material.program_spec().shadow_caster_policy()
                    != crate::rendering::ShadowCasterPolicy::None
            {
                object.as_dyn().update_shadow_vertices(&|mut vb| {
                    update_first_joint_positions(
                        &mut vb,
                        &geometry.vertices,
                        &self.v_bone_id,
                        &skin_mats,
                    );
                });
            }
        }
        let mut last = self.last_skin_mats.borrow_mut();
        last.clear();
        last.extend_from_slice(&skin_mats);
        self.skinned_once.set(true);
    }
}

#[cfg(test)]
#[path = "skinned_mesh_tests.rs"]
mod tests;
