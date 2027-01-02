use super::allocator::DeviceAllocator;
use super::buffer::{Buffer, BufferType};
use super::material::VulkanMaterial;
use super::uniform_buffers::DynamicUniformBufferManager;
use crate::components::mesh::skinned_mesh::{SkinMatrix, accumulate};
use crate::math::{Mat44, Vec3};
use crate::rendering::ScenePreparer;
use crate::rendering::render_object::{
    CameraClipSample, SharedColorCameraClip, SharedColorClipDepth, SharedColorClipPolicy,
    camera_clip_sample,
};
use crate::rendering::vulkan::adhoc_command_runner::AdhocCommandRunner;
use crate::rendering::vulkan::descriptor_managers::DescriptorManager;
use crate::rendering::{BlendMode, RenderObject, TEXTURED_NO_LIGHT_PROGRAM, VertexBuffer};
use ash::vk;
use std::cell::{Cell, OnceCell, Ref, RefCell, RefMut};
use std::error::Error;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(super) enum SkinBoundsRead {
    Control,
    Unsupported,
    MainFrustum,
    MainMetadata,
    MissingSortPoint,
    Mirror,
    Shadow,
    Other,
}

impl SkinBoundsRead {
    fn scan_metric(self) -> &'static str {
        match self {
            Self::Control => "mesh.skin_alpha_scan.control",
            Self::Unsupported => "mesh.skin_alpha_scan.unsupported",
            Self::MainFrustum => "mesh.skin_alpha_scan.main_frustum",
            Self::MainMetadata => "mesh.skin_alpha_scan.main_metadata",
            Self::MissingSortPoint => "mesh.skin_alpha_scan.missing_sort_point",
            Self::Mirror => "mesh.skin_alpha_scan.mirror",
            Self::Shadow => "mesh.skin_alpha_scan.shadow",
            Self::Other => "mesh.skin_alpha_scan.other",
        }
    }
}

pub struct VulkanRenderObject {
    vertices: RefCell<VertexBuffer>,
    _indices: Vec<u32>,
    host_dynamic: bool,
    vertex_revision: Cell<u64>,
    shadow_pose: OnceCell<ShadowPose>,
    first_joint_shadow: OnceCell<FirstJointShadow>,
    weighted_skin: OnceCell<Vec<WeightedSkinVertex>>,
    weighted_bound_indices: OnceCell<Option<Box<[u32]>>>,
    weighted_skin_buffer: OnceCell<Buffer>,
    weighted_pose: RefCell<Option<(Rc<Vec<SkinMatrix>>, u32)>>,
    weighted_bounds_pending: Cell<bool>,

    dub_manager: Arc<DynamicUniformBufferManager>,
    descriptor_manager: Rc<DescriptorManager>,
    vertex_buffer: Option<Buffer>,
    index_buffer: Buffer,
    active_index_count: Cell<u32>,
    material: Rc<VulkanMaterial>,
    follow_up: Option<(Rc<VulkanMaterial>, vk::DescriptorSet)>,
    follow_up_requires_translucency: bool,
    camera_clip: OnceCell<CameraClip>,
    actor_override: OnceCell<ActorOverride>,
    color_override: OnceCell<ColorOverride>,
    grass_material: OnceCell<Rc<VulkanMaterial>>,
    custom_param_material: OnceCell<Rc<VulkanMaterial>>,
    per_object_descriptor_set: vk::DescriptorSet,
    dub_index: usize,
    /// Second dynamic-UBO slot holding this object's *shadow* model matrix.
    /// Identical to `dub_index`'s model for ordinary objects, but billboards
    /// write a camera-independent (flat) matrix here so cast shadows don't
    /// yaw with the camera. The shadow depth pass binds this slot.
    shadow_dub_index: usize,
    /// Local-space bounds of the *current* vertex data. Recomputed
    /// whenever [`RenderObject::update_vertices`] rewrites the buffer:
    /// CPU-skinned meshes deform their positions every frame, so a
    /// construction-time (bind-pose) snapshot would make the frustum
    /// culler drop posed limbs that moved outside the rest pose (e.g. a
    /// character's head vanishing while it sits on a bed).
    local_centroid: Cell<[f32; 3]>,
    local_aabb: Cell<Option<([f32; 3], [f32; 3])>>,
    tracked_rigid_group: Cell<bool>,
}

struct ShadowPose {
    vertices: RefCell<VertexBuffer>,
    revision: Cell<u64>,
    bounds: Cell<Option<([f32; 3], [f32; 3])>>,
}

#[repr(C)]
pub(super) struct FirstJointVertex {
    pub(super) position: [f32; 3],
    pub(super) uv: [f32; 2],
    pub(super) joint: u32,
}

#[repr(C)]
pub(super) struct WeightedSkinVertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    pub(super) joints: [u32; 4],
    pub(super) weights: [f32; 4],
}

fn exact_weighted_bounds(
    vertices: &[WeightedSkinVertex],
    palette: &[SkinMatrix],
) -> ([f32; 3], [f32; 3]) {
    scan_alpha_bounds(vertices.iter(), palette)
}

fn scan_alpha_bounds<'a>(
    vertices: impl Iterator<Item = &'a WeightedSkinVertex> + Clone,
    palette: &[SkinMatrix],
) -> ([f32; 3], [f32; 3]) {
    #[cfg(target_arch = "x86_64")]
    {
        #[derive(Clone, Copy)]
        enum Mode {
            Scalar,
            Sse,
            Verify,
        }
        static MODE: std::sync::OnceLock<Mode> = std::sync::OnceLock::new();
        let mode =
            *MODE.get_or_init(
                || match std::env::var("RADIANCE_EXACT_ALPHA_SSE").as_deref() {
                    Ok("0") => Mode::Scalar,
                    Ok("verify") => Mode::Verify,
                    _ => Mode::Sse,
                },
            );
        match mode {
            Mode::Sse => return scan_weighted_bounds_sse(vertices, palette),
            Mode::Verify => {
                let scalar = scan_weighted_bounds(vertices.clone(), palette);
                let sse = scan_weighted_bounds_sse(vertices, palette);
                assert_eq!(bounds_bits(sse), bounds_bits(scalar));
                crate::perf::count("mesh.skin_alpha_sse_verified", 1);
                return sse;
            }
            Mode::Scalar => {}
        }
    }
    scan_weighted_bounds(vertices, palette)
}

#[cfg(target_arch = "x86_64")]
fn bounds_bits((min, max): ([f32; 3], [f32; 3])) -> ([u32; 3], [u32; 3]) {
    (min.map(f32::to_bits), max.map(f32::to_bits))
}

#[cfg(target_arch = "x86_64")]
fn scan_weighted_bounds_sse<'a>(
    mut vertices: impl Iterator<Item = &'a WeightedSkinVertex>,
    palette: &[SkinMatrix],
) -> ([f32; 3], [f32; 3]) {
    use std::arch::x86_64::*;

    // SSE is baseline on x86-64. The fourth lane is unused.
    unsafe {
        let columns: Vec<_> = palette
            .iter()
            .map(|matrix| {
                let [x, y, z, _] = matrix.shadow_gpu_rows();
                std::array::from_fn::<_, 4, _>(|i| _mm_set_ps(0., z[i], y[i], x[i]))
            })
            .collect();
        let posed = |vertex: &WeightedSkinVertex| {
            let [x, y, z] = vertex.position.map(|v| _mm_set1_ps(v));
            let mut sum = _mm_setzero_ps();
            for (joint, weight) in vertex.joints.into_iter().zip(vertex.weights) {
                if weight != 0.0 {
                    let [a, b, c, d] = columns[joint as usize];
                    let p = _mm_add_ps(
                        _mm_add_ps(
                            _mm_add_ps(_mm_mul_ps(x, a), _mm_mul_ps(y, b)),
                            _mm_mul_ps(z, c),
                        ),
                        d,
                    );
                    sum = _mm_add_ps(sum, _mm_mul_ps(_mm_set1_ps(weight), p));
                }
            }
            sum
        };
        let mut min = posed(vertices.next().expect("validated weighted vertices"));
        let mut max = min;
        for vertex in vertices {
            let p = posed(vertex);
            // SSE chooses its second operand on ties or unordered comparisons.
            min = _mm_min_ps(p, min);
            max = _mm_max_ps(p, max);
        }
        let mut lo = [0.; 4];
        let mut hi = [0.; 4];
        _mm_storeu_ps(lo.as_mut_ptr(), min);
        _mm_storeu_ps(hi.as_mut_ptr(), max);
        ([lo[0], lo[1], lo[2]], [hi[0], hi[1], hi[2]])
    }
}

thread_local! {
    static ALPHA_INDEX_VIEW_NS: Cell<Option<u64>> = const { Cell::new(None) };
}

fn dedup_alpha_bounds_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED
        .get_or_init(|| std::env::var_os("RADIANCE_DEDUP_ALPHA_BOUNDS").is_some_and(|v| v == "1"))
}

pub(super) struct AlphaIndexViewBudget(Option<u64>);

const ALPHA_INDEX_BUDGET_NS: u64 = 1_000_000;

impl AlphaIndexViewBudget {
    pub(super) fn begin() -> Option<Self> {
        dedup_alpha_bounds_enabled()
            .then(|| Self(ALPHA_INDEX_VIEW_NS.with(|time| time.replace(Some(0)))))
    }
}

impl Drop for AlphaIndexViewBudget {
    fn drop(&mut self) {
        if let Some(ns) = ALPHA_INDEX_VIEW_NS.with(|time| time.replace(self.0)) {
            crate::perf::gauge("mesh.skin_alpha_index_view_ns", ns);
        }
    }
}

fn unique_bound_indices(vertices: &[WeightedSkinVertex]) -> Option<Box<[u32]>> {
    u32::try_from(vertices.len()).ok()?;
    // Keep the first occurrence in scan order, including its float bit patterns.
    let mut seen = std::collections::HashSet::with_capacity(vertices.len());
    let indices: Vec<_> = vertices
        .iter()
        .enumerate()
        .filter_map(|(i, v)| {
            seen.insert((
                v.position.map(f32::to_bits),
                v.joints,
                v.weights.map(f32::to_bits),
            ))
            .then_some(i as u32)
        })
        .collect();
    (indices.len() < vertices.len()).then(|| indices.into_boxed_slice())
}

fn scan_weighted_bounds<'a>(
    mut vertices: impl Iterator<Item = &'a WeightedSkinVertex>,
    palette: &[SkinMatrix],
) -> ([f32; 3], [f32; 3]) {
    let posed = |vertex: &WeightedSkinVertex| {
        let [x, y, z] = vertex.position;
        let bind = Vec3::new(x, y, z);
        let mut position = Vec3::new(0., 0., 0.);
        // Admission guarantees affine matrices and weights that are not
        // rescaled on the CPU. Preserve slot order, including sparse slots.
        for (joint, weight) in vertex.joints.into_iter().zip(vertex.weights) {
            if weight != 0.0 {
                accumulate(
                    &mut position,
                    weight,
                    palette[joint as usize].affine_position(&bind),
                );
            }
        }
        [position.x, position.y, position.z]
    };
    let mut min = posed(vertices.next().expect("validated weighted vertices"));
    let mut max = min;
    for vertex in vertices {
        let point = posed(vertex);
        for axis in 0..3 {
            if point[axis] < min[axis] {
                min[axis] = point[axis];
            } else if point[axis] > max[axis] {
                max[axis] = point[axis];
            }
        }
    }
    (min, max)
}

#[cfg(test)]
#[test]
fn weighted_alpha_sort_bounds_preserve_sparse_and_near_unit_blends() {
    let vertex = |position, joints, weights| WeightedSkinVertex {
        position,
        joints,
        weights,
        normal: [0.; 3],
        uv: [0.; 2],
    };
    let a = Vec3::new(-2., 3., 6.);
    let b = Vec3::new(7., -1., 2.);
    let first = || {
        vertex(
            [a.x, a.y, a.z],
            [1, u32::MAX, 0, 1],
            [0.5, 0., 0.375, 0.12495],
        )
    };
    let mut seam = first();
    seam.uv = [0.25, 0.75];
    let vertices = [
        first(),
        seam,
        vertex(
            [b.x, b.y, b.z],
            [1, u32::MAX, u32::MAX, u32::MAX],
            [0.99995, -0., 0., 0.],
        ),
    ];
    let mut second = Mat44::new_identity();
    second[0][2] = 0.31;
    second[1][3] = -7.2;
    second[2][3] = 2.4;
    let palette = [
        SkinMatrix::new(Mat44::new_identity()),
        SkinMatrix::new(second),
    ];
    let (min, max) = exact_weighted_bounds(&vertices, &palette);
    let unique = unique_bound_indices(&vertices).unwrap();
    assert_eq!(unique.as_ref(), [0, 2]);
    let reduced = scan_weighted_bounds(unique.iter().map(|&i| &vertices[i as usize]), &palette);
    assert_eq!(reduced.0.map(f32::to_bits), min.map(f32::to_bits));
    assert_eq!(reduced.1.map(f32::to_bits), max.map(f32::to_bits));
    #[cfg(target_arch = "x86_64")]
    {
        assert_eq!(
            bounds_bits(scan_weighted_bounds_sse(vertices.iter(), &palette)),
            bounds_bits((min, max))
        );
        for v in &vertices {
            assert_eq!(
                bounds_bits(scan_weighted_bounds_sse(std::iter::once(v), &palette)),
                bounds_bits(scan_weighted_bounds(std::iter::once(v), &palette))
            );
        }
    }

    let mut alternate_joint = first();
    alternate_joint.joints[0] = 0;
    let mut alternate_weight = first();
    alternate_weight.weights[0] -= 0.125;
    alternate_weight.weights[2] += 0.125;
    assert!(unique_bound_indices(&[first(), alternate_joint, alternate_weight]).is_none());

    let mut blended = Vec3::new(0., 0., 0.);
    accumulate(&mut blended, 0.5, palette[1].position(&a));
    accumulate(&mut blended, 0.375, palette[0].position(&a));
    accumulate(&mut blended, 0.12495, palette[1].position(&a));
    let near_unit = Vec3::scalar_mul(0.99995, &palette[1].position(&b));
    assert_eq!(
        min.map(f32::to_bits),
        [blended.x, near_unit.y, near_unit.z].map(f32::to_bits)
    );
    assert_eq!(
        max.map(f32::to_bits),
        [near_unit.x, blended.y, blended.z].map(f32::to_bits)
    );
}

struct FirstJointShadow {
    vertices: Vec<FirstJointVertex>,
    buffer: OnceCell<Buffer>,
    palette: RefCell<Option<Rc<Vec<SkinMatrix>>>>,
    bounds: Cell<([f32; 3], [f32; 3])>,
}

struct CameraClip {
    center: [f32; 3],
    distance: Cell<f32>,
    fade: Cell<Option<u8>>,
    shared_color_policy: Cell<Option<SharedColorClipPolicy>>,
    shared_color_latch: Cell<bool>,
    view_color: Cell<Option<[u8; 4]>>,
    culled: Cell<bool>,
    enabled: Cell<bool>,
    translucent: Rc<VulkanMaterial>,
    white: OnceCell<Rc<VulkanMaterial>>,
}

struct ActorOverride {
    alpha: Cell<Option<f32>>,
    tint: Cell<Option<[f32; 3]>>,
    material: Rc<VulkanMaterial>,
    translucent: Rc<VulkanMaterial>,
}

struct ColorOverride {
    color: Cell<Option<[u8; 4]>>,
    material: Rc<VulkanMaterial>,
    translucent: Rc<VulkanMaterial>,
    opaque_depth_write: OnceCell<Rc<VulkanMaterial>>,
    translucent_depth_write: OnceCell<Rc<VulkanMaterial>>,
}

impl RenderObject for VulkanRenderObject {
    fn set_active_index_count(&self, count: u32) -> bool {
        if count > self.index_buffer.element_count() {
            return false;
        }
        self.active_index_count.set(count);
        true
    }

    fn set_color_override(&self, color: Option<[u8; 4]>) -> bool {
        let Some(color) = color else {
            if let Some(state) = self.color_override.get() {
                state.color.set(None);
            }
            return true;
        };
        if !VulkanMaterial::supports_color_override(
            self.material.program_spec(),
            self.material.key().blend,
            &self.material.params(),
        ) {
            return false;
        }
        self.invalidate_rigid_group();
        let state = self.color_override.get_or_init(|| ColorOverride {
            color: Cell::new(None),
            material: Rc::new((*self.material).clone()),
            translucent: Rc::new(self.material.alpha_blend_variant()),
            opaque_depth_write: OnceCell::new(),
            translucent_depth_write: OnceCell::new(),
        });
        state.color.set(Some(color));
        true
    }

    fn set_alpha_override(&self, alpha: Option<f32>) -> bool {
        let Some(value) = alpha else {
            if let Some(state) = self.actor_override.get() {
                state.alpha.set(None);
            }
            return true;
        };
        if !value.is_finite() || !self.material.program_spec().supports_actor_alpha_tint() {
            return false;
        }
        self.invalidate_rigid_group();
        let state = self.actor_override.get_or_init(|| ActorOverride {
            alpha: Cell::new(None),
            tint: Cell::new(None),
            material: Rc::new((*self.material).clone()),
            translucent: Rc::new(self.material.alpha_blend_variant()),
        });
        state.alpha.set(Some(value));
        true
    }

    fn set_custom_material_flag_y(&self, value: f32) {
        self.invalidate_rigid_group();
        let material = self
            .custom_param_material
            .get_or_init(|| Rc::new((*self.material).clone()));
        material.update_params(crate::rendering::MaterialParams {
            custom_opacity: Some(value),
            ..self.material.params()
        });
    }

    fn set_grass_opacity(&self, opacity: f32) {
        if self.material.program_spec().surface_role() != crate::rendering::SurfaceRole::GrassWind {
            return;
        }
        let material = self
            .grass_material
            .get_or_init(|| Rc::new((*self.material).clone()));
        material.update_opacity(self.material.params(), opacity);
    }

    fn set_tint_override(&self, tint: Option<[f32; 3]>) -> bool {
        let Some(rgb) = tint else {
            if let Some(state) = self.actor_override.get() {
                state.tint.set(None);
            }
            return true;
        };
        if !rgb.iter().all(|c| c.is_finite())
            || !self.material.program_spec().supports_actor_alpha_tint()
        {
            return false;
        }
        self.invalidate_rigid_group();
        let state = self.actor_override.get_or_init(|| ActorOverride {
            alpha: Cell::new(None),
            tint: Cell::new(None),
            material: Rc::new((*self.material).clone()),
            translucent: Rc::new(self.material.alpha_blend_variant()),
        });
        state.tint.set(Some(rgb));
        true
    }

    fn set_camera_clip(&self, clip: Option<([f32; 3], f32)>) -> bool {
        self.configure_camera_clip(clip, None)
    }

    fn set_camera_clip_shared_color(&self, clip: Option<SharedColorCameraClip>) -> bool {
        self.configure_camera_clip(
            clip.map(|clip| (clip.center, clip.distance)),
            clip.map(|clip| clip.policy),
        )
    }

    fn update_vertices(&self, updater: &dyn Fn(RefMut<VertexBuffer>)) {
        self.invalidate_rigid_group();
        self.weighted_pose.borrow_mut().take();
        self.weighted_bounds_pending.set(false);
        updater(self.vertices.borrow_mut());
        self.vertex_revision
            .set(self.vertex_revision.get().wrapping_add(1));
        let (aabb, centroid) = Self::compute_bounds(&self.vertices.borrow());
        self.local_aabb.set(aabb);
        self.local_centroid.set(centroid);
    }

    fn update_shadow_vertices(&self, updater: &dyn Fn(RefMut<VertexBuffer>)) {
        self.invalidate_rigid_group();
        if let Some(shadow) = self.first_joint_shadow.get() {
            shadow.palette.borrow_mut().take();
        }
        let pose = self.shadow_pose.get_or_init(|| ShadowPose {
            vertices: RefCell::new(self.vertices.borrow().clone()),
            revision: Cell::new(0),
            bounds: Cell::new(None),
        });
        updater(pose.vertices.borrow_mut());
        pose.revision.set(pose.revision.get().wrapping_add(1));
        pose.bounds.set(pose.vertices.borrow().aabb_min_max());
    }

    fn local_centroid(&self) -> [f32; 3] {
        self.local_centroid_for(SkinBoundsRead::Other)
    }

    fn local_aabb(&self) -> Option<([f32; 3], [f32; 3])> {
        self.local_aabb_for(SkinBoundsRead::Other)
    }

    fn set_uv_xform(&self, scale: [f32; 2], offset: [f32; 2]) {
        self.material.update_uv_xform(scale, offset);
    }

    fn set_uv_affine(&self, transform: crate::rendering::UvTransform) {
        self.material.update_uv_affine(transform);
    }

    fn reset_uv_draw_clock(&self) {
        self.material.reset_uv_draw_clock();
    }

    fn advance_uv_draw_clock(&self, delta: f32) -> Option<f32> {
        self.material.advance_uv_draw_clock(delta)
    }

    fn material_debug_name(&self) -> Option<&str> {
        Some(self.material.debug_name())
    }

    fn uv_animation_binding(&self) -> Option<&str> {
        self.material.uv_animation_binding()
    }

    fn material_texture_name(&self) -> Option<&str> {
        self.material.texture_names().first().map(String::as_str)
    }
}

impl VulkanRenderObject {
    pub(in crate::rendering) fn resource_owner(&self) -> &Rc<DescriptorManager> {
        &self.descriptor_manager
    }

    pub(in crate::rendering) fn belongs_to(&self, owner: &Rc<DescriptorManager>) -> bool {
        Rc::ptr_eq(self.resource_owner(), owner)
    }

    fn configure_camera_clip(
        &self,
        clip: Option<([f32; 3], f32)>,
        policy: Option<SharedColorClipPolicy>,
    ) -> bool {
        let Some((center, distance)) = clip else {
            if let Some(clip) = self.camera_clip.get() {
                if let Some(policy) = clip.shared_color_policy.take() {
                    self.set_color_override(Some(policy.reset_color));
                }
                clip.enabled.set(false);
                clip.fade.set(None);
                clip.culled.set(false);
            }
            return true;
        };
        let supported = if policy.is_some() {
            VulkanMaterial::supports_color_override(
                self.material.program_spec(),
                self.material.key().blend,
                &self.material.params(),
            )
        } else {
            self.material.key().program == &TEXTURED_NO_LIGHT_PROGRAM
        };
        if !center.iter().all(|v| v.is_finite())
            || !distance.is_finite()
            || distance < 0.
            || !supported
        {
            log::debug!(
                "Camera clipping rejected for material {} ({:?})",
                self.material.debug_name(),
                self.material.key()
            );
            return false;
        }
        let clip = self.camera_clip.get_or_init(|| CameraClip {
            center,
            distance: Cell::new(distance),
            fade: Cell::new(None),
            shared_color_policy: Cell::new(None),
            shared_color_latch: Cell::new(false),
            view_color: Cell::new(None),
            culled: Cell::new(false),
            enabled: Cell::new(true),
            translucent: Rc::new(self.material.alpha_blend_variant()),
            white: OnceCell::new(),
        });
        if clip.center != center
            || (clip.enabled.get() && clip.shared_color_policy.get().is_some() && policy.is_none())
        {
            return false;
        }
        self.invalidate_rigid_group();
        clip.distance.set(distance);
        clip.enabled.set(true);
        let previous = clip.shared_color_policy.replace(policy);
        if let Some(policy) = policy
            && previous.is_none()
        {
            self.set_color_override(Some(policy.reset_color));
            clip.fade.set(None);
            clip.culled.set(false);
            clip.shared_color_latch.set(policy.initial_latch);
        }
        true
    }

    pub fn new(
        vertices: VertexBuffer,
        indices: Vec<u32>,
        material: Rc<VulkanMaterial>,
        host_dynamic: bool,
        allocator: &Rc<DeviceAllocator>,
        command_runner: &Rc<AdhocCommandRunner>,
        dub_manager: &Arc<DynamicUniformBufferManager>,
        descriptor_manager: &Rc<DescriptorManager>,
    ) -> Result<Self, Box<dyn Error>> {
        let vertex_buffer = if host_dynamic {
            None
        } else {
            Some(Buffer::new_device_buffer_with_data(
                allocator,
                BufferType::Vertex,
                vertices.data(),
                command_runner,
            )?)
        };

        let index_buffer = Buffer::new_device_buffer_with_data(
            allocator,
            BufferType::Index,
            &indices,
            command_runner,
        )?;

        let per_object_descriptor_set =
            descriptor_manager.allocate_per_object_descriptor_set(&material)?;
        let dub_index = dub_manager.allocate_buffer();
        let shadow_dub_index = dub_manager.allocate_buffer();

        let (local_aabb, local_centroid) = Self::compute_bounds(&vertices);

        Ok(Self {
            vertices: RefCell::new(vertices),
            _indices: indices,
            material,
            follow_up: None,
            follow_up_requires_translucency: false,
            camera_clip: OnceCell::new(),
            actor_override: OnceCell::new(),
            color_override: OnceCell::new(),
            grass_material: OnceCell::new(),
            custom_param_material: OnceCell::new(),
            host_dynamic,
            vertex_revision: Cell::new(0),
            shadow_pose: OnceCell::new(),
            first_joint_shadow: OnceCell::new(),
            weighted_skin: OnceCell::new(),
            weighted_bound_indices: OnceCell::new(),
            weighted_skin_buffer: OnceCell::new(),
            weighted_pose: RefCell::new(None),
            weighted_bounds_pending: Cell::new(false),
            dub_manager: dub_manager.clone(),
            vertex_buffer,
            active_index_count: Cell::new(index_buffer.element_count()),
            index_buffer,
            per_object_descriptor_set,
            dub_index,
            shadow_dub_index,
            descriptor_manager: descriptor_manager.clone(),
            local_centroid: Cell::new(local_centroid),
            local_aabb: Cell::new(local_aabb),
            tracked_rigid_group: Cell::new(false),
        })
    }

    /// Local-space `(aabb, centroid)` of a vertex buffer's positions.
    fn compute_bounds(vertices: &VertexBuffer) -> (Option<([f32; 3], [f32; 3])>, [f32; 3]) {
        let aabb = vertices.aabb_min_max();
        let centroid = aabb
            .map(|(min, max)| {
                [
                    0.5 * (min[0] + max[0]),
                    0.5 * (min[1] + max[1]),
                    0.5 * (min[2] + max[2]),
                ]
            })
            .unwrap_or([0.0, 0.0, 0.0]);
        (aabb, centroid)
    }

    pub fn vertex_buffer(&self) -> Option<&Buffer> {
        self.vertex_buffer.as_ref()
    }

    pub(super) fn with_follow_up(
        mut self,
        material: Rc<VulkanMaterial>,
        requires_translucency: bool,
    ) -> Result<Self, Box<dyn Error>> {
        let set = self
            .descriptor_manager
            .allocate_per_object_descriptor_set(&material)?;
        self.follow_up = Some((material, set));
        self.follow_up_requires_translucency = requires_translucency;
        Ok(self)
    }

    pub(super) fn follow_up(&self) -> Option<&(Rc<VulkanMaterial>, vk::DescriptorSet)> {
        self.follow_up.as_ref().filter(|_| {
            !self.follow_up_requires_translucency || self.material_rc().params().tint[3] < 1.
        })
    }

    pub fn vertices(&self) -> Ref<'_, VertexBuffer> {
        self.vertices.borrow()
    }

    pub fn has_dynamic_vertices(&self) -> bool {
        self.host_dynamic || self.vertex_revision.get() != 0
    }

    pub(crate) fn is_water_surface(&self) -> bool {
        // Runtime material variants keep the base program's surface role.
        self.material.program_spec().surface_role() == crate::rendering::SurfaceRole::Water
    }

    pub(super) fn has_static_culling_bounds(&self) -> bool {
        let program = self.material.program_spec();
        !self.has_dynamic_vertices()
            && self.shadow_pose.get().is_none()
            && self.grass_material.get().is_none()
            && program.billboard_mode() != crate::rendering::BillboardMode::ViewAligned
            && program.surface_role() != crate::rendering::SurfaceRole::GrassWind
    }

    pub(super) fn can_group_rigid_bounds(&self) -> bool {
        let program = self.material.program_spec();
        self.has_static_culling_bounds()
            && self.first_joint_shadow.get().is_none()
            && self.weighted_skin.get().is_none()
            && self.camera_clip.get().is_none()
            && self.actor_override.get().is_none()
            && self.color_override.get().is_none()
            && self.custom_param_material.get().is_none()
            && self.material.key().depth != crate::rendering::DepthMode::Skybox
            && !self.material.params().visibility_background
            && program.billboard_mode() == crate::rendering::BillboardMode::None
            && !self.is_water_surface()
    }

    pub(super) fn track_rigid_group_membership(&self) {
        self.tracked_rigid_group.set(true);
    }

    fn invalidate_rigid_group(&self) {
        if self.tracked_rigid_group.replace(false) {
            super::rigid_group::invalidate_membership();
        }
    }

    pub fn vertex_revision(&self) -> u64 {
        self.vertex_revision.get()
    }

    pub(super) fn shadow_vertices(&self) -> Option<(Ref<'_, VertexBuffer>, u64)> {
        self.shadow_pose
            .get()
            .map(|pose| (pose.vertices.borrow(), pose.revision.get()))
    }

    pub(crate) fn set_first_joint_shadow(
        &self,
        source: &VertexBuffer,
        indices: &[[usize; 4]],
        palette: &Rc<Vec<SkinMatrix>>,
        bounds: ([f32; 3], [f32; 3]),
    ) -> bool {
        if self.material.shadow_samples_alpha() && source.tex_coord(0).is_none() {
            return false;
        }
        self.invalidate_rigid_group();
        let shadow = self.first_joint_shadow.get_or_init(|| FirstJointShadow {
            vertices: (0..source.count())
                .map(|i| {
                    let p = source.position(i).unwrap();
                    FirstJointVertex {
                        position: [p.x, p.y, p.z],
                        uv: source.tex_coord(i).map_or([0.; 2], |uv| [uv.x, uv.y]),
                        joint: u32::try_from(indices[i][0]).unwrap_or(u32::MAX),
                    }
                })
                .collect(),
            buffer: OnceCell::new(),
            palette: RefCell::new(None),
            bounds: Cell::new(bounds),
        });
        *shadow.palette.borrow_mut() = Some(palette.clone());
        shadow.bounds.set(bounds);
        true
    }

    pub(super) fn first_joint_palette(&self) -> Option<Rc<Vec<SkinMatrix>>> {
        self.first_joint_shadow.get()?.palette.borrow().clone()
    }

    pub(crate) fn supports_weighted_skin(&self) -> bool {
        let material = self.material();
        material.program_spec().desc().vulkan.has_weighted_skin()
            && (matches!(
                material.key().blend,
                BlendMode::Opaque | BlendMode::AlphaTest
            ) || self.weighted_skin_needs_exact_bounds())
            && self.follow_up.is_none()
            && !self.has_camera_clip()
    }

    pub(crate) fn weighted_skin_needs_exact_bounds(&self) -> bool {
        self.material().key().blend == BlendMode::AlphaBlend
            && self.material().params().two_pass_alpha_split.is_some()
    }

    pub(crate) fn set_weighted_skin(
        &self,
        bind: &VertexBuffer,
        indices: &[[usize; 4]],
        weights: &[[f32; 4]],
        palette: &Rc<Vec<SkinMatrix>>,
        influence_count: u32,
        bounds: ([f32; 3], [f32; 3]),
    ) {
        self.invalidate_rigid_group();
        self.weighted_skin.get_or_init(|| {
            (0..bind.count())
                .map(|i| {
                    let p = bind.position(i).expect("weighted bind position");
                    let n = bind.normal(i).expect("weighted bind normal");
                    let uv = bind.tex_coord(i).expect("weighted bind UV");
                    WeightedSkinVertex {
                        position: [p.x, p.y, p.z],
                        normal: [n.x, n.y, n.z],
                        uv: [uv.x, uv.y],
                        joints: indices[i].map(|id| u32::try_from(id).unwrap_or(u32::MAX)),
                        weights: weights[i],
                    }
                })
                .collect()
        });
        *self.weighted_pose.borrow_mut() = Some((palette.clone(), influence_count));
        let pending = self.weighted_skin_needs_exact_bounds();
        self.weighted_bounds_pending.set(pending);
        self.local_aabb.set(Some(bounds));
        if !pending {
            let (min, max) = bounds;
            self.local_centroid
                .set(std::array::from_fn(|i| min[i] * 0.5 + max[i] * 0.5));
        }
    }

    pub(super) fn local_centroid_for(&self, reason: SkinBoundsRead) -> [f32; 3] {
        self.resolve_weighted_bounds(reason);
        self.local_centroid.get()
    }

    pub(super) fn local_aabb_for(&self, reason: SkinBoundsRead) -> Option<([f32; 3], [f32; 3])> {
        self.resolve_weighted_bounds(reason);
        self.local_aabb.get()
    }

    fn resolve_weighted_bounds(&self, reason: SkinBoundsRead) {
        if self.weighted_bounds_pending.get() {
            let vertices = self.weighted_skin.get().expect("weighted bind vertices");
            let pose = self.weighted_pose.borrow();
            let (palette, _) = pose.as_ref().expect("pending weighted bounds pose");
            let _timer = crate::perf::timer("mesh.skin_alpha_sort_bounds_ns");
            let indices = if !dedup_alpha_bounds_enabled() {
                None
            } else if let Some(cached) = self.weighted_bound_indices.get() {
                cached.as_deref()
            } else if ALPHA_INDEX_VIEW_NS
                .with(|time| time.get().is_some_and(|ns| ns < ALPHA_INDEX_BUDGET_NS))
            {
                self.weighted_bound_indices
                    .get_or_init(|| {
                        let _build = crate::perf::timer("mesh.skin_alpha_index_build_ns");
                        let start = std::time::Instant::now();
                        let indices = unique_bound_indices(vertices);
                        if let Some(indices) = &indices {
                            crate::perf::count(
                                "mesh.skin_alpha_index_bytes_allocated",
                                std::mem::size_of_val(indices.as_ref()) as u64,
                            );
                        }
                        let ns = start.elapsed().as_nanos() as u64;
                        ALPHA_INDEX_VIEW_NS.with(|time| {
                            time.set(time.get().map(|total| total.saturating_add(ns)));
                        });
                        indices
                    })
                    .as_deref()
            } else {
                None
            };
            let (min, max) = if let Some(indices) = indices {
                crate::perf::count(
                    "mesh.skin_alpha_bounds_scanned_vertices",
                    indices.len() as u64,
                );
                crate::perf::count(
                    "mesh.skin_alpha_duplicate_vertices",
                    (vertices.len() - indices.len()) as u64,
                );
                scan_alpha_bounds(indices.iter().map(|&i| &vertices[i as usize]), palette)
            } else {
                crate::perf::count(
                    "mesh.skin_alpha_bounds_scanned_vertices",
                    vertices.len() as u64,
                );
                exact_weighted_bounds(vertices, palette)
            };
            self.local_aabb.set(Some((min, max)));
            self.local_centroid
                .set(std::array::from_fn(|i| 0.5 * (min[i] + max[i])));
            self.weighted_bounds_pending.set(false);
            crate::perf::count(reason.scan_metric(), 1);
        }
    }

    pub(super) fn weighted_skin_palette(&self) -> Option<(Rc<Vec<SkinMatrix>>, u32)> {
        self.weighted_pose.borrow().clone()
    }

    pub(super) fn pending_weighted_envelope(&self) -> Option<([f32; 3], [f32; 3])> {
        if self.weighted_bounds_pending.get() {
            self.local_aabb.get()
        } else {
            None
        }
    }

    #[cfg(test)]
    pub(super) fn weighted_bounds_pending(&self) -> bool {
        self.weighted_bounds_pending.get()
    }

    pub(super) fn weighted_skin_buffer(
        &self,
        allocator: &Rc<DeviceAllocator>,
    ) -> Result<vk::Buffer, Box<dyn std::error::Error>> {
        Self::try_cached_vertex_buffer(
            &self.weighted_skin_buffer,
            allocator,
            self.weighted_skin.get().expect("weighted bind vertices"),
        )
    }

    pub(super) fn first_joint_vertex_buffer(
        &self,
        allocator: &Rc<DeviceAllocator>,
    ) -> Result<vk::Buffer, Box<dyn std::error::Error>> {
        let shadow = self.first_joint_shadow.get().expect("first-joint caster");
        Self::try_cached_vertex_buffer(&shadow.buffer, allocator, &shadow.vertices)
    }

    fn try_cached_vertex_buffer<T>(
        cache: &OnceCell<Buffer>,
        allocator: &Rc<DeviceAllocator>,
        vertices: &[T],
    ) -> Result<vk::Buffer, Box<dyn std::error::Error>> {
        if let Some(buffer) = cache.get() {
            return Ok(buffer.vk_buffer());
        }
        let buffer = Buffer::new_dynamic_buffer_with_data(allocator, BufferType::Vertex, vertices)?;
        Ok(cache.get_or_init(|| buffer).vk_buffer())
    }

    pub(super) fn shadow_local_aabb(&self) -> Option<Option<([f32; 3], [f32; 3])>> {
        if let Some(shadow) = self.first_joint_shadow.get()
            && shadow.palette.borrow().is_some()
        {
            return Some(Some(shadow.bounds.get()));
        }
        self.shadow_pose.get().map(|pose| pose.bounds.get())
    }

    pub fn material_rc(&self) -> &Rc<VulkanMaterial> {
        if let Some(material) = self.grass_material.get() {
            return material;
        }
        if let Some(material) = self.custom_param_material.get() {
            return material;
        }
        let clip = self.camera_clip.get().filter(|clip| clip.enabled.get());
        let fade = clip.and_then(|clip| clip.fade.get());
        if let Some(state) = self.color_override.get()
            && let Some(color) = clip
                .and_then(|clip| clip.view_color.get())
                .or_else(|| state.color.get())
        {
            let mut params = self.material.params();
            let blend = self.material.key().blend;
            let full_color = color[3] == 255 && fade.unwrap_or(255) == 255;
            let depth_override = clip
                .filter(|_| params.shared_clip_depth_write)
                .and_then(|clip| clip.shared_color_policy.get())
                .and_then(|policy| (policy.depth)(blend, color));
            let material = if let Some(depth_override) = depth_override {
                let depth = crate::rendering::DepthMode::TestWriteLessEqual;
                match depth_override {
                    SharedColorClipDepth::Opaque => state.opaque_depth_write.get_or_init(|| {
                        Rc::new(self.material.pipeline_variant(BlendMode::Opaque, depth))
                    }),
                    SharedColorClipDepth::Blended { alpha_ref } => {
                        params.alpha_ref = alpha_ref;
                        state.translucent_depth_write.get_or_init(|| {
                            Rc::new(self.material.pipeline_variant(BlendMode::AlphaBlend, depth))
                        })
                    }
                }
            } else if blend == BlendMode::Additive || full_color {
                &state.material
            } else {
                &state.translucent
            };
            material.update_color(params, color, fade);
            return material;
        }
        if let Some(state) = self.actor_override.get() {
            let alpha = state.alpha.get();
            let tint = state.tint.get();
            if let Some(alpha) = alpha {
                // Preserve the model property separately from framebuffer-range
                // opacity: native blink travel reads its negative samples back.
                state.translucent.update_actor_tint(
                    self.material.params(),
                    tint,
                    alpha.clamp(0., 1.),
                );
                return &state.translucent;
            }
            if tint.is_some() {
                state
                    .material
                    .update_actor_tint(self.material.params(), tint, 1.);
                return &state.material;
            }
        }
        if let Some(clip) = clip {
            let byte = fade.unwrap_or(255);
            let gain = f32::from(byte) / 255.;
            let mut params = self.material.params();
            if byte < 255 {
                params.tint[..3].fill(gain);
                params.tint[3] *= gain;
                clip.translucent.update_params(params);
                return &clip.translucent;
            }
            if params.tint[..3] != [1.; 3] {
                params.tint[..3].fill(1.);
                let white = clip.white.get_or_init(|| Rc::new((*self.material).clone()));
                white.update_params(params);
                return white;
            }
        }
        &self.material
    }

    #[cfg(test)]
    pub(super) fn update_camera_clip(&self, world: &Mat44, camera: &Vec3) {
        self.prepare_camera_clip(world, camera, &crate::rendering::DefaultScenePreparer, true);
    }

    /// Returns whether the draw is culled and whether it has a temporary view color.
    pub(super) fn prepare_camera_clip(
        &self,
        world: &Mat44,
        camera: &Vec3,
        preparer: &dyn ScenePreparer,
        persist_color: bool,
    ) -> (bool, bool) {
        let Some(clip) = self.camera_clip.get().filter(|clip| clip.enabled.get()) else {
            return (false, false);
        };
        let cutoff = clip.distance.get();
        if let Some(policy) = clip.shared_color_policy.get() {
            let decision = preparer.evaluate_shared_color_clip(
                SharedColorCameraClip {
                    center: clip.center,
                    distance: cutoff,
                    policy,
                },
                world,
                camera,
                clip.shared_color_latch.get(),
            );
            if persist_color {
                clip.culled.set(decision.culled);
                clip.shared_color_latch.set(decision.latch);
                if let Some(color) = decision.color {
                    self.color_override.get().unwrap().color.set(Some(color));
                }
            } else {
                clip.view_color.set(decision.color);
                return (decision.culled, decision.color.is_some());
            }
            return (decision.culled, false);
        }
        let [x, y, z] = clip.center;
        let transform_row =
            |[right, up, at, translation]: [f32; 4]| x * right + y * up + z * at + translation;
        let center = Vec3::new(
            transform_row(world[0]),
            transform_row(world[1]),
            transform_row(world[2]),
        );
        let offset = Vec3::sub(&center, camera);
        let sample = camera_clip_sample(f64::from(offset.norm()), cutoff);
        clip.culled.set(sample == CameraClipSample::Culled);
        // A skipped draw does not overwrite the last tint.
        match sample {
            CameraClipSample::Near => clip.fade.set(None),
            CameraClipSample::Fade(byte) => clip.fade.set(Some(byte)),
            CameraClipSample::Culled => {}
        }
        (clip.culled.get(), false)
    }

    pub(super) fn clear_camera_clip_view_color(&self) {
        if let Some(clip) = self.camera_clip.get() {
            clip.view_color.set(None);
        }
    }

    #[cfg(test)]
    pub(super) fn camera_clipped(&self) -> bool {
        self.camera_clip.get().is_some_and(|clip| clip.culled.get())
    }

    pub(super) fn has_camera_clip(&self) -> bool {
        self.camera_clip
            .get()
            .is_some_and(|clip| clip.enabled.get())
    }

    pub(super) fn prelit_opacity_culled(&self) -> bool {
        self.material.program_spec().color_override_policy()
            == crate::rendering::ColorOverridePolicy::PrelitMultiplyAlpha
            && self
                .color_override
                .get()
                .and_then(|state| state.color.get())
                // Native skips atomic opacity below 0.01; keys are bytes.
                .is_some_and(|color| color[3] < 3)
    }

    pub fn index_buffer(&self) -> &Buffer {
        &self.index_buffer
    }

    pub(super) fn active_index_count(&self) -> u32 {
        self.active_index_count.get()
    }

    pub fn dub_index(&self) -> usize {
        self.dub_index
    }

    pub fn shadow_dub_index(&self) -> usize {
        self.shadow_dub_index
    }

    pub fn material(&self) -> &VulkanMaterial {
        self.material_rc()
    }

    pub fn vk_descriptor_set(&self) -> vk::DescriptorSet {
        self.per_object_descriptor_set
    }
}

impl Drop for VulkanRenderObject {
    fn drop(&mut self) {
        if let Some((_, set)) = self.follow_up.as_ref() {
            self.descriptor_manager.free_per_object_descriptor_set(*set);
        }
        self.descriptor_manager
            .free_per_object_descriptor_set(self.per_object_descriptor_set);
        self.dub_manager.deallocate_buffer(self.dub_index);
        self.dub_manager.deallocate_buffer(self.shadow_dub_index);
    }
}
