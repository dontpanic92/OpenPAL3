use std::{
    cell::{Cell, RefCell, RefMut},
    rc::Rc,
};

use crosscom::ComRc;
use serde::Serialize;

use crate::{
    comdef::{IArmatureComponent, IComponentImpl, IEntity, IEntityExt, ISkinnedMeshComponentImpl},
    math::{Mat44, Quaternion, Vec3},
    rendering::{ComponentFactory, VertexBuffer, VertexComponents},
};

use super::Geometry;
pub use super::armature::{ArmatureComponent, IArmatureComponentExt};
pub use super::hanim_bone::{HAnimBoneComponent, IHAnimBoneComponentExt};

pub struct SkinnedMeshComponent {
    entity: ComRc<IEntity>,
    component_factory: Rc<dyn ComponentFactory>,
    geometry: Geometry,
    armature: ComRc<IArmatureComponent>,
    bones: Vec<ComRc<IEntity>>,
    v_bone_id: Vec<[usize; 4]>,
    v_weights: Vec<[f32; 4]>,
    bond_poses: Vec<Mat44>,
    skin_mats_cache: RefCell<Vec<Mat44>>,
    last_skin_mats: RefCell<Vec<Mat44>>,
    skinned_once: Cell<bool>,
    model_sphere_center: Cell<Option<[f32; 3]>>,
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
        let bones = armature.bones();
        let bone_count = bond_poses.len().min(bones.len());
        Self {
            entity,
            component_factory,
            geometry,
            armature,
            bones,
            bond_poses,
            v_bone_id,
            v_weights,
            skin_mats_cache: RefCell::new(Vec::with_capacity(bone_count)),
            last_skin_mats: RefCell::new(Vec::with_capacity(bone_count)),
            skinned_once: Cell::new(false),
            model_sphere_center: Cell::new(None),
            camera_clip_distance: Cell::new(None),
            color_override: Cell::new(None),
        }
    }

    pub fn supports_color_override(&self) -> bool {
        self.component_factory
            .supports_color_override(&self.geometry.material)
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
        let mut objects = vec![];

        let ro = self.component_factory.create_render_object(
            self.geometry.vertices.clone(),
            self.geometry.indices.clone(),
            &self.geometry.material,
            true,
        );
        if !ro.as_dyn().set_color_override(self.color_override.get()) {
            log::warn!("Skinned mesh backend rejected model color");
        }
        if let Some(distance) = self.camera_clip_distance.get() {
            ro.as_dyn()
                .set_camera_clip(Some((self.model_sphere_center.get().unwrap(), distance)));
        }

        objects.push(ro);

        let component = self.component_factory.create_rendering_component(objects);
        self.entity
            .set_rendering_component(Some(Rc::new(component)));
    }

    fn compute_skin_mats(&self, out: &mut Vec<Mat44>) {
        out.clear();
        for (bond_pose, bone) in self.bond_poses.iter().zip(self.bones.iter()) {
            let world = bone.world_transform();
            out.push(Mat44::multiplied(world.matrix(), bond_pose));
        }
    }

    fn update_vertex_buffer(&self, mut vertex_buffer: RefMut<VertexBuffer>, skin_mats: &[Mat44]) {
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

    fn on_updating(&self, _delta_sec: f32) {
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
            let ro = objects[0].as_dyn();
            ro.update_vertices(&|vb: RefMut<VertexBuffer>| {
                self.update_vertex_buffer(vb, &[]);
            });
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
                    .all(|(a, b)| a.floats() == b.floats())
            {
                return;
            }
        }

        let ro = objects[0].as_dyn();
        ro.update_vertices(&|vb: RefMut<VertexBuffer>| {
            self.update_vertex_buffer(vb, &skin_mats);
        });
        let mut last = self.last_skin_mats.borrow_mut();
        last.clear();
        last.extend_from_slice(&skin_mats);
        self.skinned_once.set(true);
    }
}

#[cfg(test)]
#[path = "skinned_mesh_tests.rs"]
mod tests;
