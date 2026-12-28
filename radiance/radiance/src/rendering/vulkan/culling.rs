use std::{ops::Range, rc::Rc};

use crosscom::ComRc;

use super::{
    producer_index::ProducerIndex,
    render_object::VulkanRenderObject,
    rigid_group::BoundsSample,
    shadow_map::{
        CASCADE_BLEND_FRACTION, CASCADE_COUNT, CASCADE_SPLIT_LAMBDA, CascadeVolume, SHADOW_FAR_CAP,
        cascade_volume, light_basis, projected_volume, volume_view_proj,
    },
    static_prop_index::{StaticPropIndex, WorldAabb},
    uniform_buffers::PerInstanceUniformBuffer,
};
use crate::{
    comdef::{IBillboardComponent, IEntity, IEntityExt, ISkinnedMeshComponent},
    components::billboard::{BillboardComponent, TreeWind},
    components::mesh::skinned_mesh::SkinnedMeshComponent,
    math::{Mat44, Vec3},
    rendering::{
        BillboardMode, BlendMode, DepthMode, RenderObject, RenderingComponent, ScenePreparer,
        SurfaceRole,
    },
    scene::{Camera, Frustum},
};

type CasterCandidate = (
    Rc<VulkanRenderObject>,
    ShadowAdmission,
    PerInstanceUniformBuffer,
);

enum ShadowAdmission {
    Pending(Option<WorldAabb>, Option<usize>),
    Mask(usize),
}

fn shadow_intersects(bounds: Option<WorldAabb>, volume: &CascadeVolume) -> bool {
    bounds.is_none_or(|(min, max)| volume.intersects_world_aabb(min, max))
}

fn early_shadow_mask(bounds: Option<WorldAabb>, volumes: &[CascadeVolume]) -> usize {
    volumes
        .iter()
        .take(CASCADE_COUNT)
        .enumerate()
        .fold(0, |mask, (i, volume)| {
            mask | (usize::from(shadow_intersects(bounds, volume)) << i)
        })
}

struct ReflectionCandidate {
    cull_entity: usize,
    object: usize,
    bounds: WorldAabb,
    world: Mat44,
    static_slot: Option<usize>,
}

pub(super) struct CullEntity<'a> {
    pub(super) index: usize,
    pub(super) entity: &'a ComRc<IEntity>,
    pub(super) rendering: Rc<RenderingComponent>,
}

fn collect_cull_entities(entities: &[ComRc<IEntity>]) -> Vec<CullEntity<'_>> {
    entities
        .iter()
        .enumerate()
        .filter_map(|(index, entity)| {
            let rendering = entity.get_rendering_component()?;
            Some(CullEntity {
                index,
                entity,
                rendering,
            })
        })
        .collect()
}

#[derive(Clone, Copy)]
pub(super) enum CullSource<'a> {
    Visible(&'a [ComRc<IEntity>]),
    Roster(&'a Rc<crate::scene::VisibleRenderRoster>),
}

impl<'a> CullSource<'a> {
    pub(super) fn capture_draw_sources<'b>(
        self,
        draws: impl Iterator<Item = &'b Rc<VulkanRenderObject>> + Clone,
    ) -> Vec<Option<(ComRc<IEntity>, usize)>> {
        let mut sources: std::collections::HashMap<_, _> = draws
            .clone()
            .map(|object| (Rc::as_ptr(object), (0usize, None)))
            .collect();
        if sources.is_empty() {
            return Vec::new();
        }
        let (entities, _) = self.collect();
        for CullEntity {
            entity, rendering, ..
        } in entities
        {
            for (index, object) in rendering.vulkan_render_objects().iter().enumerate() {
                if let Some((count, owner)) = sources.get_mut(&Rc::as_ptr(object)) {
                    *count += 1;
                    *owner = (*count == 1).then_some((entity, index));
                }
            }
        }
        draws
            .map(|object| {
                sources[&Rc::as_ptr(object)]
                    .1
                    .map(|(entity, index)| (entity.clone(), index))
            })
            .collect()
    }

    pub(super) fn entity(self, ordinal: usize) -> Option<&'a ComRc<IEntity>> {
        match self {
            Self::Visible(entities) => entities.get(ordinal),
            Self::Roster(roster) => roster
                .entries
                .binary_search_by_key(&ordinal, |(index, _)| *index)
                .ok()
                .map(|i| &roster.entries[i].1),
        }
    }

    fn collect(self) -> (Vec<CullEntity<'a>>, usize) {
        match self {
            Self::Visible(entities) => (collect_cull_entities(entities), entities.len()),
            Self::Roster(roster) => (
                roster
                    .entries
                    .iter()
                    .filter_map(|(index, entity)| {
                        Some(CullEntity {
                            index: *index,
                            entity,
                            rendering: entity.get_rendering_component()?,
                        })
                    })
                    .collect(),
                roster.visible_count,
            ),
        }
    }
}

fn reflection_bounds_visible(
    frustum: &Frustum,
    world_clip_y: Option<f32>,
    (min, max): WorldAabb,
) -> bool {
    world_clip_y.is_none_or(|y| max[1] + y.abs().max(1.0) * (8.0 * f32::EPSILON) >= y)
        && crate::math::aabb_visible(min, max, frustum)
}

fn reflection_clip_for_object(
    preparer: &dyn ScenePreparer,
    object: &VulkanRenderObject,
    clip_y: Option<f32>,
) -> Option<f32> {
    clip_y.filter(|_| {
        preparer.reflection_clips_program(object.material().program_spec().key())
            && object.follow_up().is_none_or(|(material, _)| {
                preparer.reflection_clips_program(material.program_spec().key())
            })
    })
}

fn mirrored_frustum(camera: &Camera, water_y: f32, far_scale: f32) -> Frustum {
    let view = super::water_reflection::mirrored_view_matrix(camera, water_y);
    if (far_scale - 1.0).abs() > 1e-4 {
        let projection = camera.projection_with_far(camera.far_clip() * far_scale);
        camera.frustum_for_view_and_projection(&view, &projection)
    } else {
        camera.frustum_for_view(&view)
    }
}

fn water_plane(
    object: &VulkanRenderObject,
    world: &Mat44,
    preparer: &dyn ScenePreparer,
) -> (f32, bool) {
    let y = world_point(world, object.local_centroid())[1];
    let y = if object.material().params().emissive[3] > 1.5 {
        y.trunc()
    } else {
        preparer.planar_reflection_height(y)
    };
    (y, super::water_reflection::uses_harbor_refraction(object))
}

fn reflection_precheck_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED
        .get_or_init(|| std::env::var_os("RADIANCE_REFLECTION_PRECHECK").is_none_or(|v| v != "0"))
}

// The nearest visible water draw is selected later. Reject only planes whose
// static bounds cannot pass the main camera test.
fn possible_reflections(
    entities: &[CullEntity<'_>],
    camera: &Camera,
    main: &Frustum,
    preparer: &dyn ScenePreparer,
    far_scale: f32,
    scope: crate::scene::WaterReflectionScope,
) -> Option<Vec<(Frustum, bool)>> {
    let _timer = crate::perf::timer("vulkan.render.possible_reflections_ns");
    let mut views = Vec::new();
    let mut planes = Vec::new();
    for CullEntity {
        entity, rendering, ..
    } in entities
    {
        if !rendering.has_vulkan_water() {
            continue;
        }
        for object in rendering.vulkan_render_objects() {
            let material = object.material();
            if material.program_spec().surface_role() != SurfaceRole::Water {
                continue;
            }
            if object.has_dynamic_vertices()
                || material.program_spec().billboard_mode() != BillboardMode::None
                || entity.get_component(IBillboardComponent::uuid()).is_some()
            {
                return None;
            }
            let world = entity.world_transform();
            let world = world.matrix();
            if reflection_precheck_enabled()
                && let Some((min, max)) = object.local_aabb()
            {
                let (min, max) = crate::math::transform_aabb(min, max, world);
                if min.into_iter().chain(max).all(f32::is_finite)
                    && !crate::math::aabb_visible(min, max, main)
                {
                    continue;
                }
            }
            let plane = water_plane(object, world, preparer);
            if !plane.0.is_finite() {
                return None;
            }
            if planes.contains(&plane) {
                continue;
            }
            planes.push(plane);
            let (y, harbor) = plane;
            let policy = preparer.water_reflection_camera_policy(y, harbor, far_scale, scope);
            if policy.cull_reflection_only {
                views.push((mirrored_frustum(camera, y, policy.far_scale), harbor));
            }
        }
    }
    Some(views)
}

fn skin_passes(
    (min, max): WorldAabb,
    main: &Frustum,
    shadows: &[CascadeVolume],
    any_reflection: impl FnOnce(WorldAabb) -> bool,
) -> (bool, bool) {
    if !min.into_iter().chain(max).all(f32::is_finite) {
        return (true, true);
    }
    (
        crate::math::aabb_visible(min, max, main) || any_reflection((min, max)),
        shadows
            .iter()
            .any(|volume| volume.intersects_world_aabb(min, max)),
    )
}

// Some materials use the cutout caster pipeline even when their color pass
// blends. Return whether that pipeline is needed, or None for non-casters.
fn shadow_cutout(object: &VulkanRenderObject) -> Option<bool> {
    let material = object.material();
    if material.program_spec().shadow_caster_policy() == crate::rendering::ShadowCasterPolicy::None
    {
        return None;
    }
    match material.key().blend {
        BlendMode::Opaque => (!material.params().fog_exempt).then_some(false),
        BlendMode::AlphaTest => Some(true),
        _ => material.params().casts_shadow.then_some(true),
    }
}

#[inline]
fn material_sort_key(obj: &VulkanRenderObject) -> (bool, u32, u8, u8, u8, usize) {
    let mat = obj.material();
    let key = mat.key();
    (
        key.depth != DepthMode::Skybox,
        mat.program_handle().0,
        key.blend as u8,
        key.depth as u8,
        key.cull as u8,
        mat as *const _ as usize,
    )
}

#[derive(Clone, Copy)]
struct TransparentDrawKey {
    depth_writing: bool,
    render_last: bool,
    after_water: bool,
    order: Option<(u8, u64)>,
    distance_sorted_effect: bool,
    distance_sq: f32,
    entity: usize,
    object: usize,
    deferred_sort_token: Option<u64>,
}

#[derive(Clone, Copy)]
pub(super) struct CandidateMeta {
    pub entity_index: usize,
    pub object_index: usize,
    pub world_bounds: Option<([f32; 3], [f32; 3])>,
    pub camera_distance_sq: f32,
}

#[derive(Clone)]
enum TransparentDraw {
    Single(Rc<VulkanRenderObject>, CandidateMeta),
    Atomic(Range<usize>),
}

impl TransparentDrawKey {
    fn deferred_atomic(order: (u8, u64), distance_sq: f32, entity: usize, sort_token: u64) -> Self {
        Self {
            depth_writing: false,
            render_last: true,
            after_water: false,
            order: Some(order),
            distance_sorted_effect: true,
            distance_sq,
            entity,
            object: 0,
            deferred_sort_token: Some(sort_token),
        }
    }

    fn pass(&self) -> (bool, bool, Option<u8>) {
        (
            self.depth_writing,
            self.render_last,
            self.order.map(|(pass, _)| pass),
        )
    }

    fn compare(&self, other: &Self) -> std::cmp::Ordering {
        other
            .depth_writing
            .cmp(&self.depth_writing)
            .then(self.render_last.cmp(&other.render_last))
            .then(self.after_water.cmp(&other.after_water))
            .then(
                self.order
                    .map(|(pass, _)| pass)
                    .cmp(&other.order.map(|(pass, _)| pass)),
            )
            .then(
                self.distance_sorted_effect
                    .cmp(&other.distance_sorted_effect),
            )
            .then_with(|| {
                if self.distance_sorted_effect && other.distance_sorted_effect {
                    other.distance_sq.total_cmp(&self.distance_sq)
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .then(self.order.cmp(&other.order))
            .then_with(|| {
                if !self.depth_writing && self.order.is_none() && other.order.is_none() {
                    other
                        .distance_sq
                        .partial_cmp(&self.distance_sq)
                        .unwrap_or(std::cmp::Ordering::Equal)
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .then(self.entity.cmp(&other.entity))
            .then(self.object.cmp(&other.object))
    }
}

fn order_transparent<T: Clone>(
    draws: &mut [(TransparentDrawKey, T)],
    preparer: Option<&dyn ScenePreparer>,
) {
    draws.sort_by(|a, b| a.0.compare(&b.0));
    let Some(preparer) = preparer else {
        return;
    };
    let mut entries = Vec::new();
    for queue in draws.chunk_by_mut(|a, b| a.0.pass() == b.0.pass()) {
        let Some(pass) = queue[0].0.order.map(|(pass, _)| pass) else {
            continue;
        };
        if queue
            .iter()
            .any(|(key, _)| key.deferred_sort_token.is_none())
        {
            continue;
        }
        entries.clear();
        entries.extend(
            queue.iter().enumerate().map(|(idx, (key, _))| {
                (key.distance_sq, key.deferred_sort_token.unwrap_or(0), idx)
            }),
        );
        if preparer.reorder_deferred_pass(pass, &mut entries) && entries.len() == queue.len() {
            let snapshot: Vec<_> = queue.to_vec();
            for (dst, &(_, _, src)) in queue.iter_mut().zip(&entries) {
                *dst = snapshot[src].clone();
            }
        }
    }
}

fn world_point(world: &Mat44, local: [f32; 3]) -> [f32; 3] {
    let m = world.floats();
    [0, 1, 2].map(|i| m[i][0] * local[0] + m[i][1] * local[1] + m[i][2] * local[2] + m[i][3])
}

fn distance_sq([x, y, z]: [f32; 3], [eye_x, eye_y, eye_z]: [f32; 3]) -> f32 {
    let (dx, dy, dz) = (x - eye_x, y - eye_y, z - eye_z);
    dx * dx + dy * dy + dz * dz
}

/// Per-frame scratch storage hoisted onto `VulkanRenderingEngine` so each pass
/// Validated output of [`FrameScratch::prepare_view`], pairing the
/// authoritative [`crate::rendering::PreparedView`] with the resolved
/// `DrawListKind::Main` render-object slice.
pub(super) struct PreparedViewExecution {
    pub compiled: super::frame_plan_compiler::CompiledFramePlan,
    pub main_draws: Vec<Rc<VulkanRenderObject>>,
    pub water_reflection_policy: Option<crate::rendering::WaterReflectionCameraPolicy>,
}

/// reuses the prior frame's capacity instead of allocating fresh `Vec`s every
/// frame.
pub(super) struct FrameScratch {
    pub(super) early_shadow_admission: bool,
    pub(super) rigid_group_admission: bool,
    pub(super) producer_admission: bool,
    producer_index: ProducerIndex,
    static_props: StaticPropIndex,
    static_main: Vec<bool>,
    static_reflection: Vec<bool>,
    static_shadow: [Vec<bool>; CASCADE_COUNT],
    pub(super) opaque: Vec<Rc<VulkanRenderObject>>,
    pub(super) opaque_meta: Vec<CandidateMeta>,
    opaque_entries: Vec<(Rc<VulkanRenderObject>, CandidateMeta)>,
    pub(super) cutout: Vec<Rc<VulkanRenderObject>>,
    pub(super) cutout_meta: Vec<CandidateMeta>,
    cutout_entries: Vec<(Rc<VulkanRenderObject>, CandidateMeta)>,
    transparent: Vec<(TransparentDrawKey, TransparentDraw)>,
    deferred_atomic_draws: Vec<Rc<VulkanRenderObject>>,
    deferred_atomic_meta: Vec<CandidateMeta>,
    pub(super) transparent_ordered: Vec<Rc<VulkanRenderObject>>,
    pub(super) transparent_meta: Vec<CandidateMeta>,
    pub(super) reflection_sky: Vec<Rc<VulkanRenderObject>>,
    pub(super) reflection_opaque: Vec<Rc<VulkanRenderObject>>,
    pub(super) reflection_cutout: Vec<Rc<VulkanRenderObject>>,
    pub(super) reflection_sun: Vec<Rc<VulkanRenderObject>>,
    reflection_candidates: Vec<ReflectionCandidate>,
    pub(super) reflection_only: Vec<Rc<VulkanRenderObject>>,
    pub(super) reflection_deferred_skin: Vec<Rc<VulkanRenderObject>>,
    pub(super) visible_for_prepare: Vec<(Rc<VulkanRenderObject>, PerInstanceUniformBuffer)>,
    caster_candidates_opaque: Vec<CasterCandidate>,
    caster_candidates_cutout: Vec<CasterCandidate>,
    pub(super) shadow_casters: Vec<Vec<Rc<VulkanRenderObject>>>,
    pub(super) shadow_for_prepare: Vec<(Rc<VulkanRenderObject>, PerInstanceUniformBuffer)>,
    pub(super) primary_water: Option<(f32, bool)>,
}

#[derive(Default)]
pub(super) struct CameraClipViewColors(Vec<Rc<VulkanRenderObject>>);

impl Drop for CameraClipViewColors {
    fn drop(&mut self) {
        for object in &self.0 {
            object.clear_camera_clip_view_color();
        }
    }
}

impl FrameScratch {
    pub(super) fn record_capture_draw_signatures(&self) {
        use std::hash::{DefaultHasher, Hash, Hasher};

        fn draws(hash: &mut DefaultHasher, objects: &[Rc<VulkanRenderObject>]) {
            objects.len().hash(hash);
            for object in objects {
                Rc::as_ptr(object).hash(hash);
            }
        }

        let mut main = DefaultHasher::new();
        for list in [&self.opaque, &self.cutout, &self.transparent_ordered] {
            draws(&mut main, list);
        }
        let mut mirror = DefaultHasher::new();
        for list in [
            &self.reflection_sky,
            &self.reflection_opaque,
            &self.reflection_cutout,
            &self.reflection_only,
            &self.reflection_sun,
            &self.reflection_deferred_skin,
        ] {
            draws(&mut mirror, list);
        }
        let mut shadow = DefaultHasher::new();
        for cascade in &self.shadow_casters {
            draws(&mut shadow, cascade);
        }
        let mut instances = DefaultHasher::new();
        for list in [&self.visible_for_prepare, &self.shadow_for_prepare] {
            list.len().hash(&mut instances);
            for (object, instance) in list {
                Rc::as_ptr(object).hash(&mut instances);
                instance.hash_capture_state(&mut instances);
            }
        }
        for (name, hash) in [
            ("vulkan.capture.main_draws", main),
            ("vulkan.capture.mirror_draws", mirror),
            ("vulkan.capture.shadow_draws", shadow),
            ("vulkan.capture.instances", instances),
        ] {
            crate::perf::gauge(name, hash.finish());
        }
    }

    #[cfg(test)]
    pub(super) fn pending_reflection_candidates(&self) -> usize {
        self.reflection_candidates.len()
    }

    #[cfg(test)]
    pub(super) fn pending_shadow_candidates(&self) -> usize {
        self.caster_candidates_opaque.len() + self.caster_candidates_cutout.len()
    }

    #[cfg(test)]
    pub(super) fn transparent_entry_count(&self) -> usize {
        self.transparent.len()
    }

    pub(super) fn new() -> Self {
        Self {
            early_shadow_admission: std::env::var_os("RADIANCE_EARLY_SHADOW_ADMISSION")
                .is_some_and(|v| v == "1"),
            rigid_group_admission: std::env::var_os("RADIANCE_RIGID_GROUP_PREFILTER")
                .is_some_and(|v| v == "1"),
            producer_admission: std::env::var_os("RADIANCE_PRODUCER_INDEX")
                .is_some_and(|v| v == "1"),
            producer_index: ProducerIndex::default(),
            static_props: StaticPropIndex::default(),
            static_main: Vec::new(),
            static_reflection: Vec::new(),
            static_shadow: std::array::from_fn(|_| Vec::new()),
            opaque: Vec::new(),
            opaque_meta: Vec::new(),
            opaque_entries: Vec::new(),
            cutout: Vec::new(),
            cutout_meta: Vec::new(),
            cutout_entries: Vec::new(),
            transparent: Vec::new(),
            deferred_atomic_draws: Vec::new(),
            deferred_atomic_meta: Vec::new(),
            transparent_ordered: Vec::new(),
            transparent_meta: Vec::new(),
            reflection_sky: Vec::new(),
            reflection_opaque: Vec::new(),
            reflection_cutout: Vec::new(),
            reflection_sun: Vec::new(),
            reflection_candidates: Vec::new(),
            reflection_only: Vec::new(),
            reflection_deferred_skin: Vec::new(),
            visible_for_prepare: Vec::new(),
            caster_candidates_opaque: Vec::new(),
            caster_candidates_cutout: Vec::new(),
            shadow_casters: (0..CASCADE_COUNT).map(|_| Vec::new()).collect(),
            shadow_for_prepare: Vec::new(),
            primary_water: None,
        }
    }

    pub(super) fn clear_scene(&mut self) {
        self.opaque.clear();
        self.opaque_meta.clear();
        self.opaque_entries.clear();
        self.cutout.clear();
        self.cutout_meta.clear();
        self.cutout_entries.clear();
        self.transparent.clear();
        self.deferred_atomic_draws.clear();
        self.deferred_atomic_meta.clear();
        self.transparent_ordered.clear();
        self.transparent_meta.clear();
        self.reflection_sky.clear();
        self.reflection_opaque.clear();
        self.reflection_cutout.clear();
        self.reflection_sun.clear();
        self.reflection_candidates.clear();
        self.reflection_only.clear();
        self.reflection_deferred_skin.clear();
        self.visible_for_prepare.clear();
        self.caster_candidates_opaque.clear();
        self.caster_candidates_cutout.clear();
        self.shadow_for_prepare.clear();
        self.primary_water = None;
    }

    pub(super) fn clear_shadow_casters(&mut self) {
        for list in &mut self.shadow_casters {
            list.clear();
        }
        self.shadow_for_prepare.clear();
    }

    pub(super) fn bucketize_visible(
        &mut self,
        entities: &[ComRc<IEntity>],
        camera: &Camera,
        camera_distance_opt_enabled: bool,
        shadow_sun: Option<Vec3>,
        preparer: Option<&dyn ScenePreparer>,
        water_reflection_far_scale: f32,
        water_reflection_scope: crate::scene::WaterReflectionScope,
    ) {
        self.bucketize_with_skin_culling(
            CullSource::Visible(entities),
            camera,
            camera_distance_opt_enabled,
            shadow_sun,
            preparer,
            water_reflection_far_scale,
            water_reflection_scope,
            None,
        );
    }

    pub(super) fn bucketize_with_skin_culling(
        &mut self,
        source: CullSource<'_>,
        camera: &Camera,
        camera_distance_opt_enabled: bool,
        shadow_sun: Option<Vec3>,
        preparer: Option<&dyn ScenePreparer>,
        water_reflection_far_scale: f32,
        water_reflection_scope: crate::scene::WaterReflectionScope,
        shadow_volumes: Option<&[CascadeVolume]>,
    ) {
        self.bucketize(
            source,
            camera,
            camera_distance_opt_enabled,
            shadow_sun,
            preparer,
            water_reflection_far_scale,
            water_reflection_scope,
            shadow_volumes,
            None,
        );
    }

    pub(super) fn bucketize_auxiliary_view(
        &mut self,
        entities: &[ComRc<IEntity>],
        camera: &Camera,
        camera_distance_opt_enabled: bool,
        preparer: &dyn ScenePreparer,
        water_reflection_far_scale: f32,
        water_reflection_scope: crate::scene::WaterReflectionScope,
    ) -> CameraClipViewColors {
        let mut view_colors = CameraClipViewColors::default();
        self.bucketize(
            CullSource::Visible(entities),
            camera,
            camera_distance_opt_enabled,
            None,
            Some(preparer),
            water_reflection_far_scale,
            water_reflection_scope,
            None,
            Some(&mut view_colors),
        );
        view_colors
    }

    fn bucketize(
        &mut self,
        source: CullSource<'_>,
        camera: &Camera,
        camera_distance_opt_enabled: bool,
        shadow_sun: Option<Vec3>,
        preparer: Option<&dyn ScenePreparer>,
        water_reflection_far_scale: f32,
        water_reflection_scope: crate::scene::WaterReflectionScope,
        shadow_volumes: Option<&[CascadeVolume]>,
        mut view_colors: Option<&mut CameraClipViewColors>,
    ) {
        self.clear_scene();
        let _alpha_index_view = super::render_object::AlphaIndexViewBudget::begin();
        let shadow_basis = shadow_sun.map(light_basis);
        let shadows_enabled = shadow_basis.is_some();

        let eye = camera.transform().position();
        let camera_matrix = camera.transform().matrix();
        let camera_world = [
            camera_matrix[0][3],
            camera_matrix[1][3],
            camera_matrix[2][3],
        ];
        let mut nearest_water_dist_sq = f32::INFINITY;
        let frustum = camera.frustum();
        let default_preparer = crate::rendering::DefaultScenePreparer;
        let effective_preparer: &dyn ScenePreparer = preparer.unwrap_or(&default_preparer);
        let mut reflections = None;
        let mut skins_skipped = 0;
        let mut shadow_only_skins = 0;
        if let Some(preparer) = preparer {
            preparer.begin_view_culling(camera, &frustum);
        }
        let roster = match &source {
            CullSource::Roster(roster) => Some(*roster),
            _ => None,
        };
        let (cull_entities, visible_count) =
            crate::perf::time("vulkan.bucket.discovery_ns", || source.collect());
        let index_timer = crate::perf::timer("vulkan.bucket.static_index_ns");
        self.static_props.update(
            &cull_entities,
            visible_count,
            preparer.and_then(ScenePreparer::static_world_tag),
        );
        self.static_props
            .query(&mut self.static_main, |(min, max)| {
                crate::math::aabb_visible(min, max, &frustum)
            });
        drop(index_timer);

        let mut culled_count: u64 = 0;
        let mut total_count: u64 = 0;
        let mut static_indexed = 0;
        let mut static_main_misses = 0;
        let mut static_object_tests = 0;
        let mut static_object_misses = 0;
        let reflection_views = || {
            possible_reflections(
                &cull_entities,
                camera,
                &frustum,
                effective_preparer,
                water_reflection_far_scale,
                water_reflection_scope,
            )
        };
        let admission = if self.producer_admission
            && let Some(roster) = roster.filter(|r| r.entries.len() == cull_entities.len())
            && let Some(filter) = preparer.and_then(ScenePreparer::rigid_producer_filter)
            && (!shadows_enabled || shadow_volumes.is_some())
            && let Some(views) = reflections.get_or_insert_with(&reflection_views).as_ref()
        {
            let _timer = crate::perf::timer("vulkan.bucket.producer_index_ns");
            self.producer_index.update(roster, &cull_entities, filter);
            Some(
                self.producer_index.query(
                    &frustum,
                    views,
                    shadow_volumes
                        .filter(|_| shadows_enabled)
                        .unwrap_or_default(),
                ),
            )
        } else {
            self.producer_index.reset();
            None
        };
        let candidate_timer = crate::perf::timer("vulkan.bucket.candidates_ns");
        let early_shadow_volumes = shadow_volumes.filter(|_| self.early_shadow_admission);
        let mut shadow_rejected_early = 0;
        let mut rigid_groups_rejected = 0;
        let mut rigid_objects_skipped = 0;
        let mut rigid_bounds_reused = 0;
        let mut rigid_bounds_updated = 0;
        let mut producer_rejections = 0;
        for (
            cull_entity,
            &CullEntity {
                index: entity_idx,
                entity,
                ref rendering,
            },
        ) in cull_entities.iter().enumerate()
        {
            let producer_passes = admission.map(|admitted| admitted[cull_entity]);
            if producer_passes.is_some_and(|passes| !passes.any()) {
                producer_rejections += 1;
                let skipped = rendering.vulkan_render_objects().len() as u64;
                total_count += skipped;
                culled_count += skipped;
                continue;
            }
            let world = *entity.world_transform().matrix();
            let (world, crown, tree_lod, wind, shadow_mat, shadow_wind, billboard_caster) =
                if let Some(billboard) = entity.get_component(IBillboardComponent::uuid()) {
                    let transform = entity.transform();
                    let local = transform.borrow();
                    let billboard = billboard.inner::<BillboardComponent>();
                    let pose = billboard.render_pose(
                        &world,
                        local.matrix(),
                        camera_matrix,
                        shadow_basis.as_ref().map(|light| light.matrix()),
                    );
                    (
                        pose.visible_world,
                        pose.crown_direction,
                        pose.static_lod,
                        pose.visible_wind,
                        pose.shadow_world,
                        pose.shadow_wind,
                        true,
                    )
                } else {
                    (world, Vec3::UP, false, None, world, None, false)
                };
            let mut shadow_instance = None;
            let deferred =
                preparer.and_then(|p| p.evaluate_deferred_entity(entity, &world, camera, &frustum));
            let rigid_bounds = if self.rigid_group_admission
                && !billboard_caster
                && deferred.is_none()
                && !rendering.draw_gated_skinning
            {
                match rendering
                    .rigid_group()
                    .sample_world_bounds(rendering, &world)
                {
                    BoundsSample::Reused(bounds) => {
                        rigid_bounds_reused += 1;
                        Some(bounds)
                    }
                    BoundsSample::Updated(bounds) => {
                        rigid_bounds_updated += 1;
                        Some(bounds)
                    }
                    BoundsSample::Unsupported => None,
                }
            } else {
                None
            };
            if let Some((min, max)) = rigid_bounds
                && !crate::math::aabb_visible(min, max, &frustum)
                && (!shadows_enabled
                    || shadow_volumes.is_some_and(|volumes| {
                        !volumes
                            .iter()
                            .any(|volume| volume.intersects_world_aabb(min, max))
                    }))
                && reflections
                    .get_or_insert_with(&reflection_views)
                    .as_ref()
                    .is_some_and(|views| {
                        !views
                            .iter()
                            .any(|(view, _)| crate::math::aabb_visible(min, max, view))
                    })
            {
                rigid_groups_rejected += 1;
                rigid_objects_skipped += rendering.vulkan_render_objects().len() as u64;
                continue;
            }
            let mut allow_color = true;
            let mut allow_shadow = producer_passes.is_none_or(|passes| passes.shadow());
            if rendering.draw_gated_skinning
                && let Some(component) = entity.get_component(ISkinnedMeshComponent::uuid())
            {
                let skin = component.inner::<SkinnedMeshComponent>();
                let objects = rendering.vulkan_render_objects();
                let gpu_bounds = if (shadow_volumes.is_some()
                    || (skin.has_separate_shadow_pose()
                        && SkinnedMeshComponent::weighted_skinning_enabled()))
                    && !billboard_caster
                    && deferred.is_none()
                    && objects.iter().all(|obj| {
                        let material = obj.material();
                        !(camera_distance_opt_enabled && obj.has_camera_clip())
                            && material.key().depth != DepthMode::Skybox
                            && !material.params().visibility_background
                            && material.program_spec().billboard_mode() == BillboardMode::None
                            && !matches!(
                                material.program_spec().surface_role(),
                                SurfaceRole::Water | SurfaceRole::GrassWind
                            )
                    }) {
                    skin.pending_draw_bounds()
                } else {
                    None
                };
                if let (Some(volumes), Some((min, max))) = (shadow_volumes, gpu_bounds) {
                    let bounds = crate::math::transform_aabb(min, max, &world);
                    (allow_color, allow_shadow) =
                        skin_passes(bounds, &frustum, volumes, |(min, max)| {
                            reflections
                                .get_or_insert_with(&reflection_views)
                                .as_ref()
                                .is_none_or(|views| {
                                    views.iter().any(|(view, harbor)| {
                                        crate::math::aabb_visible(min, max, view)
                                            && objects.iter().any(|obj| {
                                                let material = obj.material();
                                                effective_preparer.classify_reflection_object(
                                                    material.program_spec().surface_role(),
                                                    material.key().blend,
                                                    material.key().depth,
                                                    *harbor,
                                                    water_reflection_scope,
                                                ) != crate::rendering::ReflectionRole::Exclude
                                            })
                                    })
                                })
                        });
                    allow_shadow &= objects.iter().any(|obj| shadow_cutout(obj).is_some());
                    if !allow_color && !allow_shadow {
                        skins_skipped += 1;
                        continue;
                    }
                }
                if !allow_color && skin.has_separate_shadow_pose() {
                    shadow_only_skins += 1;
                }
                skin.finish_pending_pose(
                    rendering,
                    allow_color,
                    allow_shadow,
                    shadow_volumes.is_some(),
                    gpu_bounds,
                );
            }
            let first_atomic_draw = self.deferred_atomic_draws.len();
            let atomic_visible = deferred.map(|d| d.visible);
            let static_slot = self
                .static_props
                .slot(entity_idx)
                .filter(|_| deferred.is_none());
            let coarse_visible = static_slot.is_none_or(|slot| self.static_main[slot]);
            static_indexed += u64::from(static_slot.is_some());
            static_main_misses += u64::from(!coarse_visible);
            for (ro_idx, vro) in rendering.vulkan_render_objects().iter().enumerate() {
                if vro.prelit_opacity_culled() {
                    continue;
                }
                if vro.material().key().depth == DepthMode::Skybox {
                    // Sky is a background, not a world-space occluder or caster.
                    self.visible_for_prepare
                        .push((vro.clone(), PerInstanceUniformBuffer::_new(&world)));
                    let center = world_point(&world, vro.local_centroid());
                    self.opaque_entries.push((
                        vro.clone(),
                        CandidateMeta {
                            entity_index: entity_idx,
                            object_index: ro_idx,
                            world_bounds: None,
                            camera_distance_sq: distance_sq(center, camera_world),
                        },
                    ));
                    total_count += 1;
                    continue;
                }
                let world = if vro.material().program_spec().billboard_mode()
                    == crate::rendering::BillboardMode::ViewAligned
                {
                    // The native quad transforms only its anchor, then expands in view XY.
                    let mut billboard = *camera_matrix;
                    for row in 0..3 {
                        billboard[row][3] = world[row][3];
                    }
                    billboard
                } else {
                    world
                };
                if camera_distance_opt_enabled {
                    let (culled, temporary_color) = vro.prepare_camera_clip(
                        &world,
                        &eye,
                        effective_preparer,
                        view_colors.is_none(),
                    );
                    if temporary_color && let Some(view_colors) = view_colors.as_deref_mut() {
                        view_colors.0.push(vro.clone());
                    }
                    if culled {
                        continue;
                    }
                }
                total_count += 1;
                let material = vro.material();
                let grass_wind = if material.program_spec().surface_role()
                    == crate::rendering::SurfaceRole::GrassWind
                {
                    material.params().uv_scale[0].abs()
                } else {
                    0.0
                };
                let local_bounds = vro.local_aabb();
                let world_aabb = if let Some(slot) = static_slot {
                    Some(self.static_props.bounds(slot, ro_idx))
                } else if atomic_visible.is_none() {
                    local_bounds.map(|(min, max)| wind_bounds(&world, min, max, wind, grass_wind))
                } else {
                    None
                };
                let visible = atomic_visible.unwrap_or_else(|| {
                    allow_color
                        && coarse_visible
                        && world_aabb.is_none_or(|(wmin, wmax)| {
                            crate::math::aabb_visible(wmin, wmax, &frustum)
                        })
                });
                if static_slot.is_some() && coarse_visible && allow_color {
                    static_object_tests += 1;
                    static_object_misses += u64::from(!visible);
                }
                if !visible {
                    culled_count += 1;
                }
                let instance = || {
                    PerInstanceUniformBuffer::with_crown(&world, crown, tree_lod)
                        .with_tree_wind(wind)
                };
                let blend = material.key().blend;
                if blend == BlendMode::AlphaBlend && material.params().visibility_background {
                    if !visible {
                        self.visible_for_prepare.push((vro.clone(), instance()));
                    }
                    self.reflection_sun.push(vro.clone());
                }
                if let Some(decision) = deferred {
                    if visible {
                        self.visible_for_prepare.push((vro.clone(), instance()));
                        self.deferred_atomic_draws.push(vro.clone());
                        self.deferred_atomic_meta.push(CandidateMeta {
                            entity_index: entity_idx,
                            object_index: ro_idx,
                            world_bounds: world_aabb,
                            camera_distance_sq: decision.distance_sq,
                        });
                    }
                    continue;
                }
                if let Some(order) = rendering.transparent_order(ro_idx) {
                    if visible {
                        let center = world_point(&world, vro.local_centroid());
                        let dist_sq = distance_sq(center, camera_world);
                        self.visible_for_prepare.push((vro.clone(), instance()));
                        self.transparent.push((
                            TransparentDrawKey {
                                // Explicit EFT registration takes precedence over material depth.
                                depth_writing: false,
                                render_last: true,
                                after_water: false,
                                order: Some(order),
                                distance_sorted_effect: false,
                                distance_sq: 0.0,
                                entity: entity_idx,
                                object: ro_idx,
                                deferred_sort_token: None,
                            },
                            TransparentDraw::Single(
                                vro.clone(),
                                CandidateMeta {
                                    entity_index: entity_idx,
                                    object_index: ro_idx,
                                    world_bounds: world_aabb,
                                    camera_distance_sq: dist_sq,
                                },
                            ),
                        ));
                    }
                    continue;
                }
                if allow_color
                    && !visible
                    && !billboard_caster
                    && producer_passes.is_none_or(|passes| passes.mirror())
                    && let Some(bounds) = world_aabb
                    && reflections
                        .get_or_insert_with(&reflection_views)
                        .as_ref()
                        .is_none_or(|views| !views.is_empty())
                {
                    self.reflection_candidates.push(ReflectionCandidate {
                        cull_entity,
                        object: ro_idx,
                        bounds,
                        world,
                        static_slot,
                    });
                }
                if allow_shadow
                    && shadows_enabled
                    && let Some(cutout) = shadow_cutout(vro)
                {
                    let candidates = if cutout {
                        &mut self.caster_candidates_cutout
                    } else {
                        &mut self.caster_candidates_opaque
                    };
                    let caster_aabb = vro
                        .shadow_local_aabb()
                        .or_else(|| billboard_caster.then_some(local_bounds))
                        .map_or(world_aabb, |bounds| {
                            bounds.map(|(min, max)| {
                                wind_bounds(&shadow_mat, min, max, shadow_wind, grass_wind)
                            })
                        });
                    let admission = if let Some(volumes) = early_shadow_volumes
                        && static_slot.is_none()
                    {
                        ShadowAdmission::Mask(early_shadow_mask(caster_aabb, volumes))
                    } else {
                        ShadowAdmission::Pending(caster_aabb, static_slot)
                    };
                    if matches!(admission, ShadowAdmission::Mask(0)) {
                        shadow_rejected_early += 1;
                    } else {
                        let instance = shadow_instance.get_or_insert_with(|| {
                            PerInstanceUniformBuffer::_new(&shadow_mat).with_tree_wind(shadow_wind)
                        });
                        candidates.push((vro.clone(), admission, *instance));
                    }
                }
                match blend {
                    BlendMode::Opaque => {
                        if visible {
                            let center = world_point(&world, vro.local_centroid());
                            self.visible_for_prepare.push((vro.clone(), instance()));
                            self.opaque_entries.push((
                                vro.clone(),
                                CandidateMeta {
                                    entity_index: entity_idx,
                                    object_index: ro_idx,
                                    world_bounds: world_aabb,
                                    camera_distance_sq: distance_sq(center, camera_world),
                                },
                            ));
                        }
                    }
                    BlendMode::AlphaTest => {
                        if visible {
                            let center = world_point(&world, vro.local_centroid());
                            self.visible_for_prepare.push((vro.clone(), instance()));
                            self.cutout_entries.push((
                                vro.clone(),
                                CandidateMeta {
                                    entity_index: entity_idx,
                                    object_index: ro_idx,
                                    world_bounds: world_aabb,
                                    camera_distance_sq: distance_sq(center, camera_world),
                                },
                            ));
                        }
                    }
                    BlendMode::AlphaBlend
                    | BlendMode::Additive
                    | BlendMode::Multiply
                    | BlendMode::MultiplyInverseSourceColor
                    | BlendMode::Screen
                    | BlendMode::InverseAlphaBlend
                    | BlendMode::SourceDestinationAlpha
                    | BlendMode::AlphaScreen
                    | BlendMode::ColorScreen => {
                        if !visible {
                            continue;
                        }
                        let center = world_point(&world, vro.local_centroid());
                        let dist_sq = distance_sq(center, camera_world);
                        if vro.material().program_spec().surface_role()
                            == crate::rendering::SurfaceRole::Water
                            && dist_sq < nearest_water_dist_sq
                        {
                            nearest_water_dist_sq = dist_sq;
                            // Authored Prequel waterX2 stores its reflection plane as a
                            // signed integer. Keep the drawn water at its authored height.
                            self.primary_water = Some(water_plane(vro, &world, effective_preparer));
                        }
                        self.visible_for_prepare.push((vro.clone(), instance()));
                        self.transparent.push((
                            TransparentDrawKey {
                                depth_writing: material.key().depth
                                    == DepthMode::TestWriteLessEqual,
                                render_last: material.params().render_last,
                                after_water: material.params().after_water,
                                order: None,
                                distance_sorted_effect: false,
                                distance_sq: dist_sq,
                                entity: entity_idx,
                                object: ro_idx,
                                deferred_sort_token: None,
                            },
                            TransparentDraw::Single(
                                vro.clone(),
                                CandidateMeta {
                                    entity_index: entity_idx,
                                    object_index: ro_idx,
                                    world_bounds: world_aabb,
                                    camera_distance_sq: dist_sq,
                                },
                            ),
                        ));
                    }
                }
            }
            if let Some(decision) = deferred
                && first_atomic_draw != self.deferred_atomic_draws.len()
            {
                self.transparent.push((
                    TransparentDrawKey::deferred_atomic(
                        decision.order,
                        decision.distance_sq,
                        entity_idx,
                        decision.sort_token,
                    ),
                    TransparentDraw::Atomic(first_atomic_draw..self.deferred_atomic_draws.len()),
                ));
            }
        }
        drop(candidate_timer);
        total_count += rigid_objects_skipped;
        culled_count += rigid_objects_skipped;
        crate::perf::count("vulkan.bucket.rigid_groups_rejected", rigid_groups_rejected);
        if self.rigid_group_admission {
            crate::perf::count("vulkan.bucket.rigid_bounds_reused", rigid_bounds_reused);
            crate::perf::count("vulkan.bucket.rigid_bounds_updated", rigid_bounds_updated);
        }
        crate::perf::count("vulkan.bucket.rigid_objects_skipped", rigid_objects_skipped);
        crate::perf::count("vulkan.bucket.producer_rejections", producer_rejections);
        crate::perf::gauge(
            "vulkan.bucket.producer_rejections_last",
            producer_rejections,
        );
        crate::perf::count(
            "vulkan.bucket.candidate_entities",
            cull_entities.len() as u64 - producer_rejections,
        );
        crate::perf::count("vulkan.bucket.static_indexed", static_indexed);
        crate::perf::count("vulkan.bucket.static_main_misses", static_main_misses);
        crate::perf::count("vulkan.bucket.static_object_tests", static_object_tests);
        crate::perf::count("vulkan.bucket.static_object_misses", static_object_misses);
        crate::perf::count(
            "vulkan.bucket.mirror_pending",
            self.reflection_candidates.len() as u64,
        );
        crate::perf::count(
            "vulkan.bucket.shadow_candidates",
            (self.caster_candidates_cutout.len() + self.caster_candidates_opaque.len()) as u64,
        );
        crate::perf::count("vulkan.bucket.shadow_rejected_early", shadow_rejected_early);
        crate::perf::count("mesh.skin_draw_skips", skins_skipped);
        crate::perf::count("mesh.skin_shadow_only", shadow_only_skins);
        let reflection_timer = crate::perf::timer("vulkan.bucket.reflection_only_ns");
        let mut reflection_cull = None;
        if let Some((water_y, is_harbor)) = self.primary_water {
            let policy = effective_preparer.water_reflection_camera_policy(
                water_y,
                is_harbor,
                water_reflection_far_scale,
                water_reflection_scope,
            );
            if policy.cull_reflection_only {
                let frustum = mirrored_frustum(camera, water_y, policy.far_scale);
                self.static_props
                    .query(&mut self.static_reflection, |(min, max)| {
                        crate::math::aabb_visible(min, max, &frustum)
                    });
                for candidate in self.reflection_candidates.drain(..) {
                    if candidate
                        .static_slot
                        .is_some_and(|slot| !self.static_reflection[slot])
                    {
                        continue;
                    }
                    let objects = cull_entities[candidate.cull_entity]
                        .rendering
                        .vulkan_render_objects();
                    let obj = &objects[candidate.object];
                    let role = effective_preparer.classify_reflection_object(
                        obj.material().program_spec().surface_role(),
                        obj.material().key().blend,
                        obj.material().key().depth,
                        is_harbor,
                        water_reflection_scope,
                    );
                    if role == crate::rendering::ReflectionRole::Exclude {
                        continue;
                    }
                    let clip_y =
                        reflection_clip_for_object(effective_preparer, obj, policy.world_clip_y);
                    if reflection_bounds_visible(&frustum, clip_y, candidate.bounds) {
                        // Billboard casters never enter the mirror-only staging list.
                        let instance = PerInstanceUniformBuffer::_new(&candidate.world);
                        self.visible_for_prepare.push((obj.clone(), instance));
                        self.reflection_only.push(obj.clone());
                    }
                }
                self.reflection_only
                    .sort_unstable_by_key(|obj| material_sort_key(obj));
                reflection_cull = Some((frustum, policy.world_clip_y));
            } else {
                self.reflection_candidates.clear();
            }
            drop(reflection_timer);
            crate::perf::count(
                "vulkan.bucket.mirror_only",
                self.reflection_only.len() as u64,
            );
        } else {
            self.reflection_candidates.clear();
        }
        crate::perf::gauge("vulkan.render.total_vros", total_count);
        crate::perf::gauge("vulkan.render.culled_vros", culled_count);
        crate::perf::gauge("vulkan.render.opaque_draws", self.opaque.len() as u64);
        crate::perf::gauge("vulkan.render.cutout_draws", self.cutout.len() as u64);
        #[cfg(debug_assertions)]
        log::trace!(
            "frustum cull: drew {} / {} render objects ({} culled)",
            total_count - culled_count,
            total_count,
            culled_count,
        );

        let ordering_timer = crate::perf::timer("vulkan.bucket.order_and_flatten_ns");
        // Sort opaque and cutout buckets by (MaterialKey, material_ptr) in
        // place so command recording runs in a single zero-allocation pass with
        // minimal pipeline and Set-3 material-params rebinds.
        self.opaque_entries
            .sort_unstable_by_key(|(o, _)| material_sort_key(o));
        self.cutout_entries
            .sort_unstable_by_key(|(o, _)| material_sort_key(o));
        for (ro, meta) in self.opaque_entries.drain(..) {
            self.opaque.push(ro);
            self.opaque_meta.push(meta);
        }
        for (ro, meta) in self.cutout_entries.drain(..) {
            self.cutout.push(ro);
            self.cutout_meta.push(meta);
        }
        crate::perf::gauge("vulkan.render.opaque_draws", self.opaque.len() as u64);
        crate::perf::gauge("vulkan.render.cutout_draws", self.cutout.len() as u64);

        order_transparent(&mut self.transparent, preparer);
        for (_, draw) in &self.transparent {
            match draw {
                TransparentDraw::Single(ro, meta) => {
                    self.transparent_ordered.push(ro.clone());
                    self.transparent_meta.push(*meta);
                }
                TransparentDraw::Atomic(range) => {
                    self.transparent_ordered
                        .extend_from_slice(&self.deferred_atomic_draws[range.clone()]);
                    self.transparent_meta
                        .extend_from_slice(&self.deferred_atomic_meta[range.clone()]);
                }
            }
        }
        drop(ordering_timer);
        crate::perf::gauge(
            "vulkan.render.transparent_draws",
            self.transparent_ordered.len() as u64,
        );

        if let Some((_, is_harbor)) = self.primary_water {
            let _timer = crate::perf::timer("vulkan.bucket.reflection_classify_ns");
            use crate::rendering::ReflectionRole;

            let reflected = |obj: &VulkanRenderObject, meta: &CandidateMeta| {
                reflection_cull.as_ref().is_none_or(|(frustum, clip_y)| {
                    meta.world_bounds.is_none_or(|bounds| {
                        if self
                            .static_props
                            .slot(meta.entity_index)
                            .is_some_and(|slot| !self.static_reflection[slot])
                        {
                            return false;
                        }
                        let clip_y = reflection_clip_for_object(effective_preparer, obj, *clip_y);
                        reflection_bounds_visible(frustum, clip_y, bounds)
                    })
                })
            };
            for (obj, meta) in self.opaque.iter().zip(&self.opaque_meta) {
                match effective_preparer.classify_reflection_object(
                    obj.material().program_spec().surface_role(),
                    obj.material().key().blend,
                    obj.material().key().depth,
                    is_harbor,
                    water_reflection_scope,
                ) {
                    ReflectionRole::Sky => self.reflection_sky.push(obj.clone()),
                    ReflectionRole::World if reflected(obj, meta) => {
                        self.reflection_opaque.push(obj.clone())
                    }
                    ReflectionRole::DeferredAfterSun if reflected(obj, meta) => {
                        self.reflection_deferred_skin.push(obj.clone());
                    }
                    _ => {}
                }
            }
            for (obj, meta) in self.cutout.iter().zip(&self.cutout_meta) {
                match effective_preparer.classify_reflection_object(
                    obj.material().program_spec().surface_role(),
                    obj.material().key().blend,
                    obj.material().key().depth,
                    is_harbor,
                    water_reflection_scope,
                ) {
                    ReflectionRole::Sky => self.reflection_sky.push(obj.clone()),
                    ReflectionRole::World if reflected(obj, meta) => {
                        self.reflection_cutout.push(obj.clone())
                    }
                    ReflectionRole::DeferredAfterSun if reflected(obj, meta) => {
                        self.reflection_deferred_skin.push(obj.clone());
                    }
                    _ => {}
                }
            }
            for (obj, meta) in self.transparent_ordered.iter().zip(&self.transparent_meta) {
                if effective_preparer.classify_reflection_object(
                    obj.material().program_spec().surface_role(),
                    obj.material().key().blend,
                    obj.material().key().depth,
                    is_harbor,
                    water_reflection_scope,
                ) == ReflectionRole::DeferredAfterSun
                    && reflected(obj, meta)
                {
                    self.reflection_deferred_skin.push(obj.clone());
                }
            }
            let mut non_deferred = Vec::with_capacity(self.reflection_only.len());
            for obj in self.reflection_only.drain(..) {
                match effective_preparer.classify_reflection_object(
                    obj.material().program_spec().surface_role(),
                    obj.material().key().blend,
                    obj.material().key().depth,
                    is_harbor,
                    water_reflection_scope,
                ) {
                    ReflectionRole::DeferredAfterSun => self.reflection_deferred_skin.push(obj),
                    ReflectionRole::Sky => self.reflection_sky.push(obj),
                    ReflectionRole::World if is_harbor => non_deferred.push(obj),
                    // The simple planar pass consumes the regular color buckets,
                    // not the separate harbor-only draw list.
                    ReflectionRole::World => {
                        if obj.material().key().blend == BlendMode::AlphaTest {
                            self.reflection_cutout.push(obj);
                        } else {
                            self.reflection_opaque.push(obj);
                        }
                    }
                    ReflectionRole::Exclude => {}
                }
            }
            self.reflection_only = non_deferred;
        }
    }

    /// Look up the [`VulkanRenderObject`] corresponding to a flat candidate index
    /// across `opaque`, `cutout`, and `transparent_ordered`.
    pub(super) fn candidate_object(&self, index: usize) -> &Rc<VulkanRenderObject> {
        let opaque_len = self.opaque.len();
        if index < opaque_len {
            return &self.opaque[index];
        }
        let cutout_idx = index - opaque_len;
        let cutout_len = self.cutout.len();
        if cutout_idx < cutout_len {
            return &self.cutout[cutout_idx];
        }
        &self.transparent_ordered[cutout_idx - cutout_len]
    }

    /// Build read-only [`crate::rendering::RenderCandidate`] metadata from the
    /// current view's bucketized draws.
    pub(super) fn build_render_candidates(&self) -> Vec<crate::rendering::RenderCandidate> {
        let mut candidates = Vec::with_capacity(
            self.opaque.len() + self.cutout.len() + self.transparent_ordered.len(),
        );
        for (idx, (obj, meta)) in self
            .opaque
            .iter()
            .zip(self.opaque_meta.iter())
            .chain(self.cutout.iter().zip(self.cutout_meta.iter()))
            .chain(
                self.transparent_ordered
                    .iter()
                    .zip(self.transparent_meta.iter()),
            )
            .enumerate()
        {
            let mat = obj.material();
            let key = mat.key();
            candidates.push(crate::rendering::RenderCandidate {
                candidate_index: idx,
                entity_index: meta.entity_index,
                object_index: meta.object_index,
                program: key.program,
                surface_role: mat.program_spec().surface_role(),
                blend: key.blend,
                depth: key.depth,
                cull: key.cull,
                casts_shadow: mat.params().casts_shadow,
                world_bounds: meta.world_bounds.map(|(min, max)| {
                    let center = [
                        0.5 * (min[0] + max[0]),
                        0.5 * (min[1] + max[1]),
                        0.5 * (min[2] + max[2]),
                    ];
                    let dx = max[0] - center[0];
                    let dy = max[1] - center[1];
                    let dz = max[2] - center[2];
                    crate::math::BoundingSphere {
                        center,
                        radius: (dx * dx + dy * dy + dz * dz).sqrt(),
                    }
                }),
                camera_distance_sq: meta.camera_distance_sq,
            });
        }
        candidates
    }

    /// Run a scene's [`ScenePreparer`], validate and compile the returned
    /// [`crate::rendering::PreparedView`], and resolve the final ordered
    /// `main_draws` list. Shared by main swapchain, offscreen render target,
    /// and headless GPU test rendering.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_view(
        &self,
        scene: Option<&crate::scene::CoreScene>,
        view_purpose: crate::rendering::ViewPurpose,
        camera: Option<&Camera>,
        viewport_extent: (u32, u32),
        clocks: crate::rendering::FrameClocks,
        capabilities: crate::rendering::BackendCapabilities,
        shadow_tile_size: Option<u32>,
        custom_fullscreen_effect: Option<crate::rendering::CustomFullscreenEffect>,
        color_visibility_probe: Option<[f32; 2]>,
    ) -> Result<PreparedViewExecution, crate::rendering::FramePlanError> {
        let preparer = scene
            .map(crate::scene::CoreScene::scene_preparer)
            .unwrap_or_else(|| Rc::new(crate::rendering::DefaultScenePreparer));
        let has_harbor_refraction_material = self
            .transparent_ordered
            .iter()
            .any(|obj| super::water_reflection::uses_harbor_refraction(obj));
        self.prepare_view_with(
            preparer.as_ref(),
            preparer.as_ref(),
            has_harbor_refraction_material,
            scene,
            view_purpose,
            camera,
            viewport_extent,
            clocks,
            capabilities,
            shadow_tile_size,
            custom_fullscreen_effect,
            color_visibility_probe,
        )
    }

    /// Fallback preparation using [`crate::rendering::DefaultScenePreparer`]
    /// for plan generation while preserving the scene's resolved reflection
    /// policy when a production view's custom preparer returns an invalid or
    /// unsupported plan.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_default_view(
        &self,
        scene: Option<&crate::scene::CoreScene>,
        view_purpose: crate::rendering::ViewPurpose,
        camera: Option<&Camera>,
        viewport_extent: (u32, u32),
        clocks: crate::rendering::FrameClocks,
        capabilities: crate::rendering::BackendCapabilities,
        shadow_tile_size: Option<u32>,
        custom_fullscreen_effect: Option<crate::rendering::CustomFullscreenEffect>,
        color_visibility_probe: Option<[f32; 2]>,
    ) -> PreparedViewExecution {
        let policy_preparer = scene
            .map(crate::scene::CoreScene::scene_preparer)
            .unwrap_or_else(|| Rc::new(crate::rendering::DefaultScenePreparer));
        let has_harbor_refraction_material = self
            .transparent_ordered
            .iter()
            .any(|obj| super::water_reflection::uses_harbor_refraction(obj));
        self.prepare_view_with(
            &crate::rendering::DefaultScenePreparer,
            policy_preparer.as_ref(),
            has_harbor_refraction_material,
            scene,
            view_purpose,
            camera,
            viewport_extent,
            clocks,
            capabilities,
            shadow_tile_size,
            custom_fullscreen_effect,
            color_visibility_probe,
        )
        .expect("DefaultScenePreparer must produce a valid, compilable FramePlan")
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_view_with(
        &self,
        plan_preparer: &dyn ScenePreparer,
        policy_preparer: &dyn ScenePreparer,
        has_harbor_refraction_material: bool,
        scene: Option<&crate::scene::CoreScene>,
        view_purpose: crate::rendering::ViewPurpose,
        camera: Option<&Camera>,
        viewport_extent: (u32, u32),
        clocks: crate::rendering::FrameClocks,
        capabilities: crate::rendering::BackendCapabilities,
        shadow_tile_size: Option<u32>,
        custom_fullscreen_effect: Option<crate::rendering::CustomFullscreenEffect>,
        color_visibility_probe: Option<[f32; 2]>,
    ) -> Result<PreparedViewExecution, crate::rendering::FramePlanError> {
        use crate::rendering::{DrawListKind, ScenePrepareContext};

        let default_lighting = crate::scene::SceneLighting::default();
        let lighting_ref = scene.map(|s| s.lighting());
        let lighting = lighting_ref.as_deref().unwrap_or(&default_lighting);
        let candidates = self.build_render_candidates();
        let shadow_cascade_counts: Vec<usize> = if capabilities.supports_shadows {
            self.shadow_casters.iter().map(Vec::len).collect()
        } else {
            Vec::new()
        };

        let refl_policy = if capabilities.supports_water_reflection {
            self.primary_water.map(|(water_y, is_harbor)| {
                policy_preparer.water_reflection_camera_policy(
                    water_y,
                    is_harbor,
                    lighting.water_reflection_far_scale,
                    lighting.water_reflection_scope,
                )
            })
        } else {
            None
        };
        let harbor_water_enabled = refl_policy.is_some_and(|p| p.use_harbor_target);
        let has_water_refraction = if harbor_water_enabled {
            has_harbor_refraction_material
        } else {
            refl_policy.is_some() && policy_preparer.wants_planar_refraction_snapshot()
        };
        let refl_sun_enabled = refl_policy.is_some_and(|p| p.use_sun_camera);
        let ctx = ScenePrepareContext {
            view_purpose,
            camera,
            viewport_extent,
            clocks,
            capabilities,
            candidates: &candidates,
            lighting,
            opaque_count: self.opaque.len(),
            cutout_count: self.cutout.len(),
            transparent_count: self.transparent_ordered.len(),
            shadow_cascade_counts: &shadow_cascade_counts,
            reflection_sky_count: if capabilities.supports_water_reflection {
                self.reflection_sky.len()
            } else {
                0
            },
            reflection_opaque_count: if capabilities.supports_water_reflection {
                self.reflection_opaque.len()
            } else {
                0
            },
            reflection_cutout_count: if capabilities.supports_water_reflection {
                self.reflection_cutout.len()
            } else {
                0
            },
            reflection_sun_count: if refl_sun_enabled {
                self.reflection_sun.len()
            } else {
                0
            },
            reflection_only_count: if harbor_water_enabled {
                self.reflection_only.len()
            } else {
                0
            },
            reflection_deferred_skin_count: if harbor_water_enabled {
                self.reflection_deferred_skin.len()
            } else {
                0
            },
            primary_water: self.primary_water,
            has_water_refraction,
            custom_fullscreen_effect,
            color_visibility_probe,
            shadow_tile_size,
        };

        let prepared = plan_preparer.prepare_view(&ctx);

        let main_len = prepared
            .custom_draws
            .as_ref()
            .map_or(candidates.len(), Vec::len);
        let validate_list_len = |list: DrawListKind| match list {
            DrawListKind::Main => main_len,
            DrawListKind::ShadowCascade(c) => {
                shadow_cascade_counts.get(c as usize).copied().unwrap_or(0)
            }
            DrawListKind::ReflectionSky => {
                if capabilities.supports_water_reflection {
                    self.reflection_sky.len()
                } else {
                    0
                }
            }
            DrawListKind::Reflection => {
                if capabilities.supports_water_reflection {
                    self.reflection_opaque.len()
                } else {
                    0
                }
            }
            DrawListKind::ReflectionCutout => {
                if capabilities.supports_water_reflection {
                    self.reflection_cutout.len()
                } else {
                    0
                }
            }
            DrawListKind::ReflectionSun => {
                if refl_sun_enabled {
                    self.reflection_sun.len()
                } else {
                    0
                }
            }
            DrawListKind::ReflectionOnly => {
                if harbor_water_enabled {
                    self.reflection_only.len()
                } else {
                    0
                }
            }
            DrawListKind::ReflectionDeferredSkin => {
                if harbor_water_enabled {
                    self.reflection_deferred_skin.len()
                } else {
                    0
                }
            }
        };

        prepared.validate(&capabilities, candidates.len(), validate_list_len)?;
        let compile_ctx = super::frame_plan_compiler::CompileContext {
            shadow_cascade_count: if capabilities.supports_shadows && shadow_tile_size.is_some() {
                capabilities
                    .max_shadow_cascades
                    .min(shadow_cascade_counts.len() as u8)
            } else {
                0
            },
            water_reflection_available: capabilities.supports_water_reflection
                && view_purpose == crate::rendering::ViewPurpose::Main
                && self.primary_water.is_some(),
            harbor_water_available: view_purpose == crate::rendering::ViewPurpose::Main
                && harbor_water_enabled,
            water_refraction_available: view_purpose == crate::rendering::ViewPurpose::Main
                && (harbor_water_enabled || has_water_refraction),
            bloom_available: capabilities.supports_fullscreen_effects
                && view_purpose == crate::rendering::ViewPurpose::Main
                && lighting.bloom.is_some(),
            light_scatter_available: capabilities.supports_fullscreen_effects
                && view_purpose == crate::rendering::ViewPurpose::Main
                && camera.is_some()
                && lighting.light_scatter.is_some(),
        };
        let mut compiled =
            super::frame_plan_compiler::CompiledFramePlan::compile(&prepared.plan, compile_ctx)?;

        if let Some(first_pass) = scene
            .and_then(|scene| scene.user_data::<crate::rendering::Pal4WorldShadowSource>())
            .and_then(|source| source.first_effect_pass)
        {
            let mut effect_candidates = self.opaque.len() + self.cutout.len();
            for (key, draw) in &self.transparent {
                if key.order.is_some_and(|(pass, _)| pass >= first_pass) {
                    compiled.pal4_shadow_before = match &prepared.custom_draws {
                        None => Some(effect_candidates),
                        Some(draws) => draws
                            .iter()
                            .position(|draw| draw.candidate_index >= effect_candidates),
                    };
                    break;
                }
                effect_candidates += match draw {
                    TransparentDraw::Single(..) => 1,
                    TransparentDraw::Atomic(range) => range.len(),
                };
            }
        }

        let main_draws = self.resolve_main_draws(prepared.custom_draws.as_deref());
        Ok(PreparedViewExecution {
            compiled,
            main_draws,
            water_reflection_policy: refl_policy,
        })
    }

    fn resolve_main_draws(
        &self,
        custom_draws: Option<&[crate::rendering::PreparedDraw]>,
    ) -> Vec<Rc<VulkanRenderObject>> {
        if let Some(custom) = custom_draws {
            custom
                .iter()
                .map(|draw| self.candidate_object(draw.candidate_index).clone())
                .collect()
        } else {
            let mut draws = Vec::with_capacity(
                self.opaque.len() + self.cutout.len() + self.transparent_ordered.len(),
            );
            draws.extend(self.opaque.iter().cloned());
            draws.extend(self.cutout.iter().cloned());
            draws.extend(self.transparent_ordered.iter().cloned());
            draws
        }
    }

    /// Build the per-cascade shadow-caster draw lists by culling the candidate
    /// casters (collected without camera-frustum rejection) against each
    /// cascade's light-space volume, and record each surviving caster once for
    /// `DrawFrame` preparation.
    pub(super) fn cull_shadow_casters(&mut self, volumes: &[CascadeVolume]) {
        for list in &mut self.shadow_casters {
            list.clear();
        }
        self.shadow_for_prepare.clear();
        for (volume, matches) in volumes.iter().zip(&mut self.static_shadow) {
            self.static_props
                .query(matches, |(min, max)| volume.intersects_world_aabb(min, max));
        }
        for (vro, admission, instance) in self
            .caster_candidates_opaque
            .iter()
            .chain(self.caster_candidates_cutout.iter())
        {
            let mut any = false;
            for (index, ((list, volume), matches)) in self
                .shadow_casters
                .iter_mut()
                .zip(volumes)
                .zip(&self.static_shadow)
                .enumerate()
            {
                let include = match *admission {
                    ShadowAdmission::Pending(bounds, slot) => {
                        slot.is_none_or(|slot| matches[slot]) && shadow_intersects(bounds, volume)
                    }
                    ShadowAdmission::Mask(mask) => mask & (1 << index) != 0,
                };
                if include {
                    list.push(vro.clone());
                    any = true;
                }
            }
            if any {
                self.shadow_for_prepare.push((vro.clone(), *instance));
            }
        }
    }
}

/// Compute the per-cascade light-space matrices and view-space split depths
/// for the directional CSM.
fn shadow_slice(camera: &Camera, full_aspect: Option<f32>) -> impl Fn(f32, f32) -> [Vec3; 8] {
    let cm = camera.transform().matrix();
    let cm = cm.floats();
    let cam_pos = Vec3::new(cm[0][3], cm[1][3], cm[2][3]);
    let right = Vec3::normalized(&Vec3::new(cm[0][0], cm[1][0], cm[2][0]));
    let up = Vec3::normalized(&Vec3::new(cm[0][1], cm[1][1], cm[2][1]));
    let fwd = Vec3::normalized(&Vec3::new(-cm[0][2], -cm[1][2], -cm[2][2]));

    let pm = camera.projection_matrix().floats();
    let half_height = 1.0 / pm[1][1];
    let half_width = full_aspect.map_or(1.0 / pm[0][0], |aspect| half_height * aspect);
    let orthographic = pm[3][3] == 1.0;

    move |n, f| {
        let mut corners = [Vec3::new_zeros(); 8];
        for (k, &d) in [n, f].iter().enumerate() {
            let center = Vec3::add(&cam_pos, &Vec3::scalar_mul(d, &fwd));
            let scale = if orthographic { 1.0 } else { d };
            let rx = Vec3::scalar_mul(scale * half_width, &right);
            let uy = Vec3::scalar_mul(scale * half_height, &up);
            let base = k * 4;
            corners[base] = Vec3::add(&Vec3::add(&center, &rx), &uy);
            corners[base + 1] = Vec3::add(&Vec3::sub(&center, &rx), &uy);
            corners[base + 2] = Vec3::sub(&Vec3::add(&center, &rx), &uy);
            corners[base + 3] = Vec3::sub(&Vec3::sub(&center, &rx), &uy);
        }
        corners
    }
}

pub(super) fn compute_projected_regions(
    camera: &Camera,
    sun_dir: Vec3,
    fit_depths: &[f32],
    full_aspect: f32,
) -> ([Mat44; CASCADE_COUNT], [CascadeVolume; CASCADE_COUNT]) {
    let slice = shadow_slice(camera, Some(full_aspect));
    let mut near = camera.near_clip();
    let mut matrices = [Mat44::new_identity(); CASCADE_COUNT];
    let mut volumes = [projected_volume(&slice(near, fit_depths[0]), sun_dir); CASCADE_COUNT];
    for ((matrix, volume), &far) in matrices.iter_mut().zip(&mut volumes).zip(fit_depths) {
        *volume = projected_volume(&slice(near, far), sun_dir);
        *matrix = volume_view_proj(volume);
        near = near.max(0.6 * far);
    }
    (matrices, volumes)
}

pub(super) fn compute_cascades(
    camera: &Camera,
    sun_dir: Vec3,
) -> Option<(
    [Mat44; CASCADE_COUNT],
    [f32; CASCADE_COUNT],
    [CascadeVolume; CASCADE_COUNT],
)> {
    let orthographic = camera.projection_matrix()[3][3] == 1.0;
    // Fit receivers, not the depths of whichever casters are on screen.
    let near = camera.near_clip();
    let far = camera.far_clip().min(SHADOW_FAR_CAP);
    if near >= far {
        return None;
    }

    let mut splits = [0.0f32; CASCADE_COUNT];
    for i in 0..CASCADE_COUNT {
        let p = (i + 1) as f32 / CASCADE_COUNT as f32;
        let uniform = near + (far - near) * p;
        splits[i] = if orthographic {
            uniform
        } else {
            let log = near * (far / near).powf(p);
            CASCADE_SPLIT_LAMBDA * log + (1.0 - CASCADE_SPLIT_LAMBDA) * uniform
        };
    }
    splits[CASCADE_COUNT - 1] = far;

    let slice_corners = shadow_slice(camera, None);

    let mut matrices = [Mat44::new_identity(); CASCADE_COUNT];
    let mut volumes = [CascadeVolume {
        view: Mat44::new_identity(),
        radius: 1.0,
        near: 1.0,
        far: 1.0,
    }; CASCADE_COUNT];
    for i in 0..CASCADE_COUNT {
        let start = if i == 0 {
            near
        } else {
            (splits[i - 1] - splits[i - 1] * CASCADE_BLEND_FRACTION).max(near)
        };
        let corners = slice_corners(start, splits[i]);
        volumes[i] = cascade_volume(&corners, sun_dir);
        matrices[i] = volume_view_proj(&volumes[i]);
    }

    Some((matrices, splits, volumes))
}

fn wind_bounds(
    model: &Mat44,
    min: [f32; 3],
    max: [f32; 3],
    wind: Option<TreeWind>,
    grass_wind: f32,
) -> ([f32; 3], [f32; 3]) {
    let (mut min, mut max) = crate::math::transform_aabb(min, max, model);
    if let Some(wind) = wind {
        // The change in |x|/2 + |y| cannot exceed the vertex's distance
        // from the card anchor in those axes, even when it crosses the tree root.
        let radius = |i: usize| {
            (min[i] - model[i][3])
                .abs()
                .max((max[i] - model[i][3]).abs())
        };
        let extent = 0.5 * radius(0) + radius(1);
        for (i, wave) in [wind.direction.x, wind.direction.y, wind.direction.z]
            .into_iter()
            .enumerate()
        {
            let pad = extent * wave.abs();
            min[i] -= pad;
            max[i] += pad;
        }
    }
    for i in [0, 2] {
        min[i] -= grass_wind;
        max[i] += grass_wind;
    }
    (min, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucketing_keeps_visible_ordinals_across_transform_only_nodes() {
        use crate::{
            comdef::ISceneExt,
            scene::{CoreEntity, CoreScene},
        };

        let scene = CoreScene::create();
        let root = CoreEntity::create("transform".into(), true);
        let first = CoreEntity::create("first draw".into(), true);
        let hidden = CoreEntity::create("hidden subtree".into(), false);
        let hidden_draw = CoreEntity::create("hidden draw".into(), true);
        let second = CoreEntity::create("second draw".into(), true);
        for entity in [&first, &hidden_draw, &second] {
            entity.set_rendering_component(Some(Rc::new(RenderingComponent::new())));
        }
        hidden.attach(hidden_draw);
        root.attach(first.clone());
        root.attach(hidden.clone());
        scene.add_entity(root.clone());
        scene.add_entity(second.clone());

        let visible = scene.visible_entities();
        let candidates = collect_cull_entities(&visible);
        let order: Vec<_> = candidates
            .iter()
            .map(|candidate| (candidate.index, candidate.entity.ptr_value()))
            .collect();
        assert_eq!(order, [(1, first.ptr_value()), (2, second.ptr_value())]);

        let core = scene.inner::<CoreScene>();
        let check_roster = || {
            let roster = core.visible_render_roster();
            let visible = scene.visible_entities();
            let (reference, expected_count) = CullSource::Visible(&visible).collect();
            let (cached, count) = CullSource::Roster(&roster).collect();
            assert_eq!(count, expected_count);
            assert_eq!(cached.len(), reference.len());
            for (cached, reference) in cached.iter().zip(reference) {
                assert_eq!(cached.index, reference.index);
                assert_eq!(cached.entity.ptr_value(), reference.entity.ptr_value());
                assert!(Rc::ptr_eq(&cached.rendering, &reference.rendering));
            }
            roster
        };
        let initial = check_roster();
        first
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(1., 2., 3.));
        first.set_visible(true);
        first.set_rendering_component(Some(Rc::new(RenderingComponent::new())));
        assert!(Rc::ptr_eq(&initial, &check_roster()));
        hidden.set_visible(true);
        assert!(!Rc::ptr_eq(&initial, &check_roster()));
        root.inner::<CoreEntity>()
            .detach_first("first draw")
            .unwrap();
        check_roster();
        hidden.attach(first.clone());
        check_roster();
        let replacement = CoreEntity::create("replacement".into(), true);
        hidden
            .inner::<CoreEntity>()
            .replace_child(&first, replacement.clone());
        check_roster();
        replacement.set_rendering_component(Some(Rc::new(RenderingComponent::new())));
        check_roster();
        replacement.set_rendering_component(None);
        check_roster();
        scene.remove_entity(&second);
        check_roster();
        scene.load();
        root.unload();
        check_roster();
        scene.unload();
        assert_eq!(check_roster().visible_count, 0);
    }

    #[test]
    fn draw_gated_skin_stays_current_for_mirror_only_and_shadow_only_views() {
        let main = Frustum {
            planes: [[-1., 0., 0., 0.]; 6],
        };
        let mirror = Frustum {
            planes: [[1., 0., 0., -4.]; 6],
        };
        let bounds = ([3., 0., -2.], [4., 1., -1.]);
        let light = CascadeVolume {
            view: Mat44::new_identity(),
            radius: 4.,
            near: 0.1,
            far: 8.,
        };
        let reflected = |(min, max)| crate::math::aabb_visible(min, max, &mirror);
        assert_eq!(skin_passes(bounds, &main, &[], |_| false), (false, false));
        assert_eq!(
            skin_passes(bounds, &main, &[light], |_| false),
            (false, true)
        );
        assert_eq!(skin_passes(bounds, &main, &[], reflected), (true, false));
        assert_eq!(
            skin_passes(bounds, &main, &[light], reflected),
            (true, true)
        );
        assert_eq!(
            skin_passes(([f32::NAN, 0., 0.], bounds.1), &main, &[], |_| false),
            (true, true)
        );
    }

    #[test]
    fn transparent_order_keeps_scene_depth_policies_and_interleaves_registered_draws() {
        let key = |entity, object, distance_sq, render_last, order| TransparentDrawKey {
            depth_writing: false,
            entity,
            object,
            distance_sq,
            render_last,
            after_water: false,
            order,
            distance_sorted_effect: false,
            deferred_sort_token: None,
        };
        let mut draws = [
            ("trail source", key(0, 0, 10.0, true, Some((255, 0)))),
            ("slot 0", key(0, 1, 2.0, true, Some((255, 2)))),
            ("slot 1", key(0, 2, 100.0, true, Some((255, 3)))),
            ("unrelated source", key(1, 0, 50.0, true, Some((255, 1)))),
            ("ordinary strip", key(2, 0, 1.0, true, Some((4, 4)))),
            ("near scene", key(3, 0, 3.0, false, None)),
            ("far scene", key(4, 0, 12.0, false, None)),
            (
                "near wake",
                TransparentDrawKey {
                    after_water: true,
                    ..key(7, 0, 1.0, false, None)
                },
            ),
            (
                "far wake",
                TransparentDrawKey {
                    after_water: true,
                    ..key(8, 0, 38.0, false, None)
                },
            ),
            (
                "near depth-writing leaf",
                TransparentDrawKey {
                    depth_writing: true,
                    ..key(5, 0, 2.0, false, None)
                },
            ),
            (
                "far depth-writing leaf",
                TransparentDrawKey {
                    depth_writing: true,
                    ..key(6, 0, 25.0, false, None)
                },
            ),
        ];
        draws.sort_by(|a, b| a.1.compare(&b.1));
        assert_eq!(
            draws.map(|draw| draw.0),
            [
                "near depth-writing leaf",
                "far depth-writing leaf",
                "far scene",
                "near scene",
                "far wake",
                "near wake",
                "ordinary strip",
                "trail source",
                "unrelated source",
                "slot 0",
                "slot 1"
            ]
        );
    }

    #[test]
    fn distance_sorted_effect_draws_resort_with_the_camera_inside_their_pass() {
        let mut frame = Mat44::new_identity();
        frame[0][3] = 10.0;
        let keys = |eye| {
            let key = |pass, registration, center: Option<[f32; 3]>| TransparentDrawKey {
                depth_writing: false,
                render_last: true,
                after_water: false,
                order: Some((pass, registration)),
                distance_sorted_effect: center.is_some(),
                distance_sq: center
                    .map_or(0.0, |center| distance_sq(world_point(&frame, center), eye)),
                entity: 0,
                object: 0,
                deferred_sort_token: None,
            };
            let mut draws = [
                ("near model", key(8, 0, Some([1.0, 0.0, 0.0]))),
                ("far model", key(8, 1, Some([4.0, 0.0, 0.0]))),
                ("cylinder", key(7, 2, None)),
                ("dynamic strip", key(9, 3, None)),
            ];
            draws.sort_by(|a, b| a.1.compare(&b.1));
            draws.map(|draw| draw.0)
        };
        assert_eq!(
            keys([0.0, 0.0, 0.0]),
            ["cylinder", "far model", "near model", "dynamic strip"]
        );
        assert_eq!(
            keys([20.0, 0.0, 0.0]),
            ["cylinder", "near model", "far model", "dynamic strip"]
        );
    }

    #[test]
    fn pal5_reflection_rejects_only_bounds_outside_its_view_or_below_its_clip_plane() {
        let camera = Camera::new_with_params(0.7, 16.0 / 9.0, 1.0, 1_000.0);
        let reflected = super::super::water_reflection::mirrored_view_matrix(&camera, 0.0);
        let frustum = camera.frustum_for_view(&reflected);
        let submerged = ([-1.0, -3.0, -21.0], [1.0, -2.0, -19.0]);
        let touches = ([-1.0, -3.0, -21.0], [1.0, 0.0, -19.0]);
        let outside = ([100.0, 0.0, -21.0], [102.0, 2.0, -19.0]);

        assert!(reflection_bounds_visible(&frustum, None, submerged));
        assert!(!reflection_bounds_visible(&frustum, Some(0.0), submerged));
        assert!(reflection_bounds_visible(&frustum, Some(0.0), touches));
        assert!(!reflection_bounds_visible(&frustum, Some(0.0), outside));
    }

    #[test]
    fn projected_shadows_match_retail_opening_footprints() {
        let mut camera = Camera::new();
        camera.set_perspective_vertical_half_tan(0.375);
        camera.set_aspect(16.0 / 9.0);
        camera.set_clip_planes(10.0, 3600.0);
        let eye = Vec3::new(4573.0, 654.0, 4459.0);
        let forward = Vec3::new(-0.10020061, -0.32064193, 0.9418857);
        camera
            .transform_mut()
            .set_position(&eye)
            .look_at(&Vec3::add(&eye, &Vec3::scalar_mul(1000.0, &forward)));
        let sun = Vec3::new(0.15871504, 0.9702957, 0.18258072);
        let (matrices, volumes) =
            compute_projected_regions(&camera, sun, &[400., 1000., 2000.], 1280.0 / 800.0);
        for ((matrix, volume), (width, eye_uv, eye_depth)) in matrices.iter().zip(&volumes).zip([
            (729.4221, [0.747238, 0.262762], 0.6357733),
            (1758.4346, [0.78683, 0.220004], 0.5960867),
            (3480.5247, [0.798407, 0.207501], 0.5294020),
        ]) {
            assert!(
                (volume.radius * 2.0 / width - 1.0).abs() < 2e-5,
                "{} != {width}",
                volume.radius * 2.0
            );
            let clip = Vec3::crossed_mat(&eye, matrix);
            assert!(
                (clip.x * 0.5 + 0.5 - eye_uv[0]).abs() < 1e-5,
                "{clip:?}, {eye_uv:?}"
            );
            assert!(
                (clip.y * 0.5 + 0.5 - eye_uv[1]).abs() < 1e-5,
                "{clip:?}, {eye_uv:?}"
            );
            assert!((clip.z - eye_depth).abs() < 1e-5, "{clip:?}");
        }
    }

    #[test]
    fn shadow_cascades_cover_receivers_in_the_blend_band() {
        let mut camera = Camera::new();
        camera.set_clip_planes(10.0, 1000.0);
        camera.set_orthographic(10.0);
        let sun = Vec3::new(1.0, 0.0, 0.0);
        let (matrices, splits, _) = compute_cascades(&camera, sun).unwrap();
        for i in 0..CASCADE_COUNT - 1 {
            let blend_start = splits[i] * (1.0 - CASCADE_BLEND_FRACTION);
            let receiver = Vec3::new(0.0, 4.9, -blend_start);
            for matrix in &matrices[i..=i + 1] {
                let clip = Vec3::crossed_mat(&receiver, matrix);
                assert!(clip.x.abs() <= 1.0 && clip.y.abs() <= 1.0, "{clip:?}");
                assert!((0.0..=1.0).contains(&clip.z), "{clip:?}");
            }
        }
    }

    #[test]
    fn shadow_range_never_extends_beyond_its_cap() {
        let mut camera = Camera::new();
        let sun = Vec3::new(1.0, 1.0, 0.0);
        camera.set_clip_planes(10.0, 10000.0);
        let (_, splits, _) = compute_cascades(&camera, sun).unwrap();
        assert_eq!(splits[2], SHADOW_FAR_CAP);

        camera.set_clip_planes(4100.0, 10000.0);
        assert!(compute_cascades(&camera, sun).is_none());
    }

    #[test]
    fn harbor_fallback_and_mixed_water_never_disagree_on_refraction_capabilities() {
        use crate::rendering::{
            BackendCapabilities, DepthPolicy, DrawListKind, FrameClocks, FramePass, FramePlan,
            LoadOp, PreparedView, RenderTargetId, ScenePrepareContext, ScenePreparer, ViewPurpose,
            WaterReflectionCameraPolicy,
        };
        use crate::scene::WaterReflectionScope;

        struct InvalidHarborPreparer;
        impl ScenePreparer for InvalidHarborPreparer {
            fn prepare_view(&self, _ctx: &ScenePrepareContext<'_>) -> PreparedView {
                // Deliberately invalid: out-of-bounds Main range.
                let mut plan = FramePlan::new();
                plan.push(FramePass::DrawRange {
                    label: "oob",
                    target: RenderTargetId::PrimaryColor,
                    reads: vec![],
                    load_op: LoadOp::Clear,
                    depth: DepthPolicy::Clear,
                    list: DrawListKind::Main,
                    range: 0..99,
                });
                PreparedView {
                    plan,
                    custom_draws: None,
                    secondary_views: vec![],
                }
            }

            fn water_reflection_camera_policy(
                &self,
                water_y: f32,
                is_harbor: bool,
                far_scale: f32,
                _scope: WaterReflectionScope,
            ) -> WaterReflectionCameraPolicy {
                if is_harbor {
                    WaterReflectionCameraPolicy {
                        use_harbor_target: true,
                        far_scale: 1.0,
                        sample_shadows: false,
                        use_secondary_world_fog: false,
                        world_clip_y: Some(water_y),
                        use_sky_camera: true,
                        use_sun_camera: true,
                        cull_reflection_only: true,
                    }
                } else {
                    WaterReflectionCameraPolicy {
                        use_harbor_target: false,
                        far_scale,
                        sample_shadows: false,
                        use_secondary_world_fog: false,
                        world_clip_y: None,
                        use_sky_camera: false,
                        use_sun_camera: false,
                        cull_reflection_only: false,
                    }
                }
            }
        }

        let caps = BackendCapabilities {
            supports_shadows: true,
            max_shadow_cascades: 3,
            supports_water_reflection: true,
            supports_fullscreen_effects: true,
            supports_pixel_readback: false,
        };
        let clocks = FrameClocks::default();

        // 1. Harbor scene with invalid custom plan + visible harbor refraction material:
        //    prepare_view fails, and fallback replaces only the plan while keeping the
        //    scene's resolved harbor reflection policy (no panic, refraction copy preserved).
        let mut harbor_scratch = FrameScratch::new();
        harbor_scratch.primary_water = Some((0.0, true));
        let invalid_res = harbor_scratch.prepare_view_with(
            &InvalidHarborPreparer,
            &InvalidHarborPreparer,
            true,
            None,
            ViewPurpose::Main,
            None,
            (128, 128),
            clocks,
            caps,
            None,
            None,
            None,
        );
        assert!(invalid_res.is_err());

        let fallback_exec = harbor_scratch
            .prepare_view_with(
                &crate::rendering::DefaultScenePreparer,
                &InvalidHarborPreparer,
                true,
                None,
                ViewPurpose::Main,
                None,
                (128, 128),
                clocks,
                caps,
                None,
                None,
                None,
            )
            .expect("fallback must succeed with harbor refraction material");
        assert!(
            fallback_exec
                .water_reflection_policy
                .is_some_and(|p| p.use_harbor_target),
            "fallback must preserve scene's resolved harbor reflection policy"
        );
        assert!(
            fallback_exec.compiled.has_refraction_copy,
            "harbor fallback should compile CopyResolve for visible harbor refraction"
        );

        // 2. Mixed-water scene: primary_water is ordinary water (is_harbor = false ->
        //    use_harbor_target = false), while another visible surface has a harbor
        //    refraction material. Default plan must not emit an unsupported CopyResolve.
        let mut mixed_scratch = FrameScratch::new();
        mixed_scratch.primary_water = Some((0.0, false));
        let mixed_exec = mixed_scratch
            .prepare_view_with(
                &crate::rendering::DefaultScenePreparer,
                &InvalidHarborPreparer,
                true,
                None,
                ViewPurpose::Main,
                None,
                (128, 128),
                clocks,
                caps,
                None,
                None,
                None,
            )
            .expect("mixed-water scene must compile without panicking");
        assert!(
            mixed_exec
                .water_reflection_policy
                .is_some_and(|p| !p.use_harbor_target)
        );
        assert!(!mixed_exec.compiled.has_refraction_copy);
    }
}
