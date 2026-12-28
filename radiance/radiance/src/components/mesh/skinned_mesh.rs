use std::{
    cell::{Cell, RefCell, RefMut},
    collections::BTreeMap,
    rc::Rc,
};

use crosscom::ComRc;
use serde::Serialize;

use crate::{
    comdef::{IArmatureComponent, IComponentImpl, IEntity, IEntityExt, ISkinnedMeshComponentImpl},
    math::{BoundingSphere, Mat44, Quaternion, Transform, Vec3},
    rendering::{ComponentFactory, MaterialDef, VertexBuffer, VertexComponents},
    scene::CoreEntity,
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
    first_joint_shadows: bool,
    skin_palette: Rc<RefCell<SkinPalette>>,
    applied_palette_revision: Cell<u64>,
    applied_shadow_revision: Cell<Option<u64>>,
    #[cfg(vulkan)]
    draw_bounds: Option<super::skin_bounds::SkinBounds>,
    #[cfg(vulkan)]
    weighted_skin_influences: std::cell::OnceCell<Option<u32>>,
    #[cfg(vulkan)]
    pending_pose: RefCell<Option<(u64, Rc<Vec<SkinMatrix>>)>>,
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
        let skin_palette = armature
            .inner::<ArmatureComponent>()
            .skin_palette(bond_poses);
        Self {
            entity,
            component_factory,
            geometries,
            material_overrides: RefCell::new(BTreeMap::new()),
            armature,
            bones,
            v_bone_id,
            v_weights,
            first_joint_shadows: false,
            skin_palette,
            applied_palette_revision: Cell::new(0),
            applied_shadow_revision: Cell::new(None),
            #[cfg(vulkan)]
            draw_bounds: None,
            #[cfg(vulkan)]
            weighted_skin_influences: std::cell::OnceCell::new(),
            #[cfg(vulkan)]
            pending_pose: RefCell::new(None),
            skinned_once: Cell::new(false),
            model_sphere: Cell::new(None),
            camera_clip_distance: Cell::new(None),
            color_override: Cell::new(None),
        }
    }

    pub fn with_first_joint_shadows(mut self, enabled: bool) -> Self {
        self.first_joint_shadows = enabled
            && self.geometries.iter().any(|geometry| {
                geometry.material.program_spec().shadow_caster_policy()
                    != crate::rendering::ShadowCasterPolicy::None
            });
        self
    }

    pub fn with_draw_gated_skinning(self, enabled: bool) -> Self {
        #[cfg(vulkan)]
        if enabled {
            let mut mesh = self;
            mesh.draw_bounds = super::skin_bounds::SkinBounds::new(
                &mesh.geometries,
                &mesh.v_bone_id,
                &mesh.v_weights,
                mesh.skin_palette.borrow().bind.len(),
            );
            return mesh;
        }
        let _ = enabled;
        self
    }

    #[cfg(vulkan)]
    pub(crate) fn pending_draw_bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        let pending = self.pending_pose.borrow();
        let (_, matrices) = pending.as_ref()?;
        let _timer = crate::perf::timer("mesh.skin_posed_bounds_ns");
        self.draw_bounds_for_palette(matrices)
    }

    #[cfg(vulkan)]
    pub(crate) fn draw_bounds_for_palette(
        &self,
        matrices: &[SkinMatrix],
    ) -> Option<([f32; 3], [f32; 3])> {
        self.draw_bounds.as_ref()?.posed(matrices)
    }

    #[cfg(vulkan)]
    pub(crate) fn has_separate_shadow_pose(&self) -> bool {
        self.first_joint_shadows
    }

    #[cfg(vulkan)]
    pub(crate) fn weighted_skinning_enabled() -> bool {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ENABLED.get_or_init(|| {
            std::env::var_os("RADIANCE_GPU_WEIGHTED_SKINNING").is_none_or(|v| v != "0")
        })
    }

    #[cfg(vulkan)]
    pub(crate) fn finish_pending_pose(
        &self,
        rendering: &crate::rendering::RenderingComponent,
        color: bool,
        shadow: bool,
        has_shadow_pass: bool,
        gpu_bounds: Option<([f32; 3], [f32; 3])>,
    ) -> bool {
        let mut wrote_weighted_pose = false;
        let mut pending = self.pending_pose.borrow_mut();
        if let Some((revision, matrices)) = pending.as_ref() {
            let color = color || (shadow && !self.has_separate_shadow_pose());
            if color
                && !self.color_pose_current(*revision)
                && self.has_separate_shadow_pose()
                && let Some(bounds) = gpu_bounds
                && Self::weighted_skinning_enabled()
                && rendering
                    .vulkan_render_objects()
                    .iter()
                    .all(|o| o.supports_weighted_skin())
                && let Some(influences) = *self
                    .weighted_skin_influences
                    .get_or_init(|| self.weighted_skin_influence_count(matrices.len()))
            {
                for (object, geometry) in rendering
                    .vulkan_render_objects()
                    .iter()
                    .zip(&self.geometries)
                {
                    object.set_weighted_skin(
                        &geometry.vertices,
                        &self.v_bone_id,
                        &self.v_weights,
                        matrices,
                        influences,
                        bounds,
                    );
                    if skin_bounds_census_enabled()
                        && object.weighted_skin_needs_exact_bounds()
                        && let Some(exact_bounds) =
                            crate::rendering::RenderObject::local_aabb(object.as_ref())
                    {
                        record_skin_bounds_census(bounds, exact_bounds, self.model_sphere());
                    }
                }
                self.applied_palette_revision.set(*revision);
                self.skinned_once.set(true);
                wrote_weighted_pose = true;
            }
            static GPU_SHADOWS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if shadow
                && has_shadow_pass
                && !self.shadow_pose_current(*revision)
                && let Some(bounds) = gpu_bounds
                && *GPU_SHADOWS
                    .get_or_init(|| std::env::var_os("RADIANCE_CPU_SHADOW_SKINNING").is_none())
            {
                let mut cpu_rewrites = 0;
                for (object, geometry) in rendering
                    .vulkan_render_objects()
                    .iter()
                    .zip(&self.geometries)
                {
                    if geometry.material.program_spec().shadow_caster_policy()
                        == crate::rendering::ShadowCasterPolicy::None
                    {
                        continue;
                    }
                    if !object.set_first_joint_shadow(
                        &geometry.vertices,
                        &self.v_bone_id,
                        matrices,
                        bounds,
                    ) {
                        let _total = crate::perf::timer("mesh.skin_deform_ns");
                        let _shadow = crate::perf::timer("mesh.skin_shadow_deform_ns");
                        use crate::rendering::RenderObject;
                        object.update_shadow_vertices(&|mut vb| {
                            update_first_joint_positions(
                                &mut vb,
                                &geometry.vertices,
                                &self.v_bone_id,
                                matrices,
                            );
                        });
                        cpu_rewrites += 1;
                    }
                }
                crate::perf::count("mesh.skin_shadow_rewrites", cpu_rewrites);
                self.applied_shadow_revision.set(Some(*revision));
            }
            self.write_pose(rendering, matrices, *revision, color, shadow);
            if self.color_pose_current(*revision) && self.shadow_pose_current(*revision) {
                *pending = None;
            }
        }
        wrote_weighted_pose
    }

    #[cfg(vulkan)]
    fn weighted_skin_influence_count(&self, joint_count: usize) -> Option<u32> {
        let mut max_slot = 0;
        for geometry in &self.geometries {
            let vertices = &geometry.vertices;
            if vertices.count() == 0 {
                return None;
            }
            for i in 0..vertices.count() {
                vertices.normal(i)?;
                vertices.tex_coord(i)?;
                let ids = self.v_bone_id.get(i)?;
                let weights = self.v_weights.get(i)?;
                max_slot = max_slot.max(weighted_vertex_mode(ids, weights, joint_count)?);
            }
        }
        (max_slot > 0).then_some(max_slot)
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
        self.applied_shadow_revision.set(None);
        #[cfg(vulkan)]
        self.pending_pose.take();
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
        #[cfg(vulkan)]
        let component = {
            let mut component = component;
            component.draw_gated_skinning = self.draw_bounds.is_some();
            component
        };
        self.entity
            .set_rendering_component(Some(Rc::new(component)));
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
            for (matrix, w) in active_skin_influences(ids, weights, skin_mats) {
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
pub(crate) struct SkinMatrix {
    pub(super) matrix: Mat44,
    pub(super) position_divisor: f32,
}

impl SkinMatrix {
    #[cfg(vulkan)]
    pub(crate) fn shadow_gpu_rows(&self) -> [[f32; 4]; 4] {
        let [x, y, z, _] = self.matrix.floats();
        [*x, *y, *z, [self.position_divisor, 0., 0., 0.]]
    }

    pub(crate) fn new(matrix: Mat44) -> Self {
        let [a, b, c, d] = matrix.floats()[3];
        let w = a + b + c + d;
        Self {
            matrix,
            position_divisor: if w == 0.0 { 1.0 } else { w },
        }
    }

    pub(crate) fn position(&self, v: &Vec3) -> Vec3 {
        let p = self.affine_position(v);
        let w = self.position_divisor;
        Vec3::new(p.x / w, p.y / w, p.z / w)
    }

    pub(crate) fn affine_position(&self, v: &Vec3) -> Vec3 {
        let [x, y, z, _] = self.matrix.floats();
        Vec3::new(
            v.x * x[0] + v.y * x[1] + v.z * x[2] + x[3],
            v.x * y[0] + v.y * y[1] + v.z * y[2] + y[3],
            v.x * z[0] + v.y * z[1] + v.z * z[2] + z[3],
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

fn active_skin_influences<'a>(
    ids: &'a [usize; 4],
    weights: &'a [f32; 4],
    matrices: &'a [SkinMatrix],
) -> impl Iterator<Item = (&'a SkinMatrix, f32)> {
    ids.iter().zip(weights).filter_map(|(&id, &weight)| {
        if weight == 0.0 {
            return None;
        }
        Some((matrices.get(id)?, weight))
    })
}

pub(crate) fn accumulate(target: &mut Vec3, weight: f32, value: Vec3) {
    target.x += weight * value.x;
    target.y += weight * value.y;
    target.z += weight * value.z;
}

#[cfg(vulkan)]
fn weighted_vertex_mode(ids: &[usize; 4], weights: &[f32; 4], joint_count: usize) -> Option<u32> {
    if (weights.iter().sum::<f32>() - 1.0).abs() > 1e-4 {
        return None;
    }
    let mut mode = 0;
    for (slot, &weight) in weights.iter().enumerate() {
        if !weight.is_finite() || weight < 0.0 {
            return None;
        }
        if weight != 0.0 {
            if ids[slot] >= joint_count || u32::try_from(ids[slot]).is_err() {
                return None;
            }
            mode = slot as u32 + 1;
        }
    }
    // The direct first-joint path would drop a near-unit weight that CPU skinning retains.
    Some(if mode == 1 && weights[0] != 1.0 {
        2
    } else {
        mode
    })
}

fn normalize_or(vector: Vec3, fallback: Vec3) -> Vec3 {
    let length = (vector.x * vector.x + vector.y * vector.y + vector.z * vector.z).sqrt();
    if length > 1.0e-6 {
        Vec3::scalar_mul(1.0 / length, &vector)
    } else {
        fallback
    }
}

#[cfg(vulkan)]
pub(crate) fn skin_bounds_census_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("RADIANCE_POSE_WORK_CENSUS").is_some_and(|v| v == "1"))
}

#[cfg(vulkan)]
fn record_skin_bounds_census(
    (lo, hi): ([f32; 3], [f32; 3]),
    exact: ([f32; 3], [f32; 3]),
    sphere: Option<BoundingSphere>,
) {
    let (exact_lo, exact_hi) = exact;
    if (0..3).all(|axis| {
        lo[axis].is_finite()
            && hi[axis].is_finite()
            && exact_lo[axis].is_finite()
            && exact_hi[axis].is_finite()
            && lo[axis] <= hi[axis]
            && exact_lo[axis] <= exact_hi[axis]
    }) {
        let slack = (0..3).flat_map(|axis| {
            [
                f64::from(exact_lo[axis]) - f64::from(lo[axis]),
                f64::from(hi[axis]) - f64::from(exact_hi[axis]),
            ]
        });
        crate::perf::count("mesh.skin_coarse_bounds_samples", 1);
        if slack.clone().any(|value| value < 0.) {
            crate::perf::count("mesh.skin_coarse_bounds_escapes", 1);
        }
        crate::perf::gauge(
            "mesh.skin_coarse_bounds_slack_milli",
            (slack.fold(0., f64::max) * 1000.).ceil() as u64,
        );
    } else {
        crate::perf::count("mesh.skin_coarse_bounds_invalid", 1);
    }

    if let Some(escape) = sphere.and_then(|sphere| authored_skin_bounds_escape(sphere, exact)) {
        crate::perf::count("mesh.skin_authored_bounds_samples", 1);
        if escape > 0. {
            crate::perf::count("mesh.skin_authored_bounds_escapes", 1);
        }
        crate::perf::gauge(
            "mesh.skin_authored_bounds_escape_milli",
            (escape * 1000.).ceil() as u64,
        );
    }
}

#[cfg(vulkan)]
fn authored_skin_bounds_escape(
    sphere: BoundingSphere,
    (min, max): ([f32; 3], [f32; 3]),
) -> Option<f64> {
    if sphere.radius < 0.
        || !sphere.radius.is_finite()
        || !sphere
            .center
            .into_iter()
            .chain(min)
            .chain(max)
            .all(f32::is_finite)
    {
        return None;
    }
    let radius = f64::from(sphere.radius);
    let mut escape = 0.0_f64;
    for axis in 0..3 {
        let center = f64::from(sphere.center[axis]);
        escape = escape.max(center - radius - f64::from(min[axis]));
        escape = escape.max(f64::from(max[axis]) - (center + radius));
    }
    Some(escape)
}

pub(super) struct SkinPalette {
    bind: Vec<Mat44>,
    matrices: Rc<Vec<SkinMatrix>>,
    revisions: Vec<u64>,
    revision: u64,
}

impl SkinPalette {
    pub(super) fn new(bind: Vec<Mat44>) -> Self {
        let bone_count = bind.len();
        Self {
            bind,
            matrices: Rc::new(Vec::with_capacity(bone_count)),
            revisions: Vec::with_capacity(bone_count),
            revision: 0,
        }
    }

    pub(super) fn matches_bind(&self, bind: &[Mat44]) -> bool {
        self.bind.len() == bind.len()
            && self.bind.iter().zip(bind).all(|(a, b)| {
                a.floats()
                    .iter()
                    .flatten()
                    .zip(b.floats().iter().flatten())
                    .all(|(a, b)| a.to_bits() == b.to_bits())
            })
    }

    fn refresh_joint(&mut self, index: usize, world: &Transform) -> Option<bool> {
        let revision = world.version();
        if self.revisions.get(index) == Some(&revision) {
            return None;
        }
        let matrix = Mat44::multiplied(world.matrix(), &self.bind[index]);
        let matrices = Rc::make_mut(&mut self.matrices);
        if let Some(previous) = matrices.get_mut(index) {
            self.revisions[index] = revision;
            let changed = previous.matrix.floats() != matrix.floats();
            *previous = SkinMatrix::new(matrix);
            Some(changed)
        } else {
            self.revisions.push(revision);
            matrices.push(SkinMatrix::new(matrix));
            Some(true)
        }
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
            crate::perf::count("mesh.skin_vertex_rewrites", objects.len() as u64);
            return;
        }

        let mut palette = self.skin_palette.borrow_mut();
        let joint_count = self.bones.len().min(palette.bind.len());
        let (matrices_built, changed) = self
            .armature
            .inner::<ArmatureComponent>()
            .measure_palette_refresh(joint_count, || {
                let mut matrices_built = 0;
                let mut changed = false;
                for (index, bone) in self.bones[..joint_count].iter().enumerate() {
                    let world = bone.inner::<CoreEntity>().world_transform_ref();
                    if let Some(joint_changed) = palette.refresh_joint(index, &world) {
                        matrices_built += 1;
                        changed |= joint_changed;
                    }
                }
                (matrices_built, changed)
            });
        if matrices_built == 0 && self.skinned_once.get() {
            crate::perf::count("mesh.skin_revision_hits", 1);
        } else if matrices_built != 0 {
            crate::perf::count("mesh.skin_matrices_built", matrices_built);
        }
        if changed {
            palette.revision = palette.revision.wrapping_add(1);
        }
        if self.color_pose_current(palette.revision) && self.shadow_pose_current(palette.revision) {
            return;
        }

        #[cfg(vulkan)]
        if self.draw_bounds.is_some() && rc.vulkan_render_objects().len() == objects.len() {
            self.pending_pose
                .replace(Some((palette.revision, palette.matrices.clone())));
            return;
        }
        self.write_pose(&rc, &palette.matrices, palette.revision, true, true);
    }
}

impl SkinnedMeshComponent {
    fn color_pose_current(&self, revision: u64) -> bool {
        self.skinned_once.get() && self.applied_palette_revision.get() == revision
    }

    fn shadow_pose_current(&self, revision: u64) -> bool {
        !self.first_joint_shadows || self.applied_shadow_revision.get() == Some(revision)
    }

    fn write_pose(
        &self,
        rendering: &crate::rendering::RenderingComponent,
        skin_mats: &[SkinMatrix],
        revision: u64,
        color: bool,
        shadow: bool,
    ) {
        let color = color && !self.color_pose_current(revision);
        let shadow = shadow && !self.shadow_pose_current(revision);
        if !color && !shadow {
            return;
        }
        let _timer = crate::perf::timer("mesh.skin_deform_ns");
        let objects = rendering.render_objects();
        let mut shadow_rewrites = 0;
        for (object, geometry) in objects.iter().zip(&self.geometries) {
            if color {
                let _timer = crate::perf::timer("mesh.skin_color_deform_ns");
                object.as_dyn().update_vertices(&|vb| {
                    self.update_vertex_buffer(vb, geometry, skin_mats);
                });
            }
            if shadow
                && geometry.material.program_spec().shadow_caster_policy()
                    != crate::rendering::ShadowCasterPolicy::None
            {
                let _timer = crate::perf::timer("mesh.skin_shadow_deform_ns");
                object.as_dyn().update_shadow_vertices(&|mut vb| {
                    update_first_joint_positions(
                        &mut vb,
                        &geometry.vertices,
                        &self.v_bone_id,
                        skin_mats,
                    );
                });
                shadow_rewrites += 1;
            }
        }
        if color {
            crate::perf::count("mesh.skin_vertex_rewrites", objects.len() as u64);
            self.applied_palette_revision.set(revision);
            self.skinned_once.set(true);
        }
        if shadow {
            crate::perf::count("mesh.skin_shadow_rewrites", shadow_rewrites);
            self.applied_shadow_revision.set(Some(revision));
        }
    }
}

#[cfg(test)]
#[path = "skinned_mesh_tests.rs"]
mod tests;
