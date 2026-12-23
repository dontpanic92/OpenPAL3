use std::{ops::Range, rc::Rc};

use crosscom::ComRc;

use super::{
    render_object::VulkanRenderObject,
    shadow_map::{
        CASCADE_BLEND_FRACTION, CASCADE_COUNT, CASCADE_SPLIT_LAMBDA, CascadeVolume, SHADOW_FAR_CAP,
        cascade_volume, light_basis, projected_volume, volume_view_proj,
    },
    uniform_buffers::PerInstanceUniformBuffer,
};
use crate::{
    comdef::{IBillboardComponent, IEntity, IEntityExt},
    components::billboard::{BillboardComponent, TreeWind},
    math::{BoundingSphere, Mat44, Vec3, renderware_sqrt},
    rendering::{BlendMode, DepthMode, RenderObject, ShaderProgram},
    scene::{BspView, BspVisibility, Camera, Frustum},
};

type CasterCandidate = (
    Rc<VulkanRenderObject>,
    Option<([f32; 3], [f32; 3])>,
    PerInstanceUniformBuffer,
);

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

struct TransparentDrawKey {
    depth_writing: bool,
    render_last: bool,
    after_water: bool,
    order: Option<(u8, u64)>,
    distance_sorted_effect: bool,
    distance_sq: f32,
    entity: usize,
    object: usize,
    native_atomic: Option<NativeAtomicOrder>,
}

struct NativeAtomicOrder {
    owner: Rc<()>,
    sector: u64,
    sync: (u64, u32, u32),
}

impl NativeAtomicOrder {
    fn enqueue_key(&self) -> (u64, std::cmp::Reverse<(u64, u32, u32)>) {
        (self.sector, std::cmp::Reverse(self.sync))
    }
}

enum TransparentDraw {
    Single(Rc<VulkanRenderObject>),
    Atomic(Range<usize>),
}

impl TransparentDrawKey {
    fn deferred_atomic(
        order: (u8, u64),
        distance_sq: f32,
        entity: usize,
        native_atomic: Option<NativeAtomicOrder>,
    ) -> Self {
        Self {
            depth_writing: false,
            render_last: true,
            after_water: false,
            order: Some(order),
            distance_sorted_effect: true,
            distance_sq,
            entity,
            object: 0,
            native_atomic,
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

fn order_transparent<T>(draws: &mut [(TransparentDrawKey, T)], blocked_passes: &[bool; 256]) {
    draws.sort_by(|a, b| a.0.compare(&b.0));
    for queue in draws.chunk_by_mut(|a, b| a.0.pass() == b.0.pass()) {
        let Some(pass) = queue[0].0.order.map(|(pass, _)| pass) else {
            continue;
        };
        let Some(first) = queue[0].0.native_atomic.as_ref() else {
            continue;
        };
        if blocked_passes[pass as usize]
            || queue.iter().any(|(key, _)| {
                !key.distance_sq.is_finite()
                    || key
                        .native_atomic
                        .as_ref()
                        .is_none_or(|entry| !Rc::ptr_eq(&first.owner, &entry.owner))
            })
        {
            continue;
        }
        queue.sort_by_key(|(key, _)| key.native_atomic.as_ref().unwrap().enqueue_key());
        if queue.windows(2).any(|pair| {
            pair[0].0.native_atomic.as_ref().unwrap().enqueue_key()
                == pair[1].0.native_atomic.as_ref().unwrap().enqueue_key()
        }) {
            queue.sort_by(|a, b| a.0.compare(&b.0));
            continue;
        }
        sort_native_deferred(queue);
    }
}

/// Compare the deferred ordering of pre-material CPU rows with a single-owner control.
/// Input must be in collector order and contain only admitted atomics from one pass.
/// Returns input indices in production-metadata and control order, respectively.
pub fn deferred_atomic_order_readback(
    rows: &[(ComRc<IEntity>, Option<u64>, f32)],
) -> [Vec<usize>; 2] {
    let control_owner = Rc::new(());
    [false, true].map(|control| {
        let mut blocked = [false; 256];
        let mut draws: Vec<_> = rows
            .iter()
            .enumerate()
            .map(|(index, (entity, sector, distance))| {
                let rendering = entity
                    .get_rendering_component()
                    .expect("deferred row has no rendering component");
                let (order, _) = rendering.deferred_atomic().expect("row is not deferred");
                let owner = if control {
                    Some(control_owner.clone())
                } else {
                    rendering.deferred_queue_owner()
                };
                let source = owner.zip(
                    entity
                        .inner::<crate::scene::CoreEntity>()
                        .deferred_atomic_sync_key(),
                );
                if source.is_none() {
                    blocked[order.0 as usize] = true;
                }
                let native = source
                    .zip(*sector)
                    .map(|((owner, sync), sector)| NativeAtomicOrder {
                        owner,
                        sector,
                        sync,
                    });
                (
                    TransparentDrawKey::deferred_atomic(order, *distance, index, native),
                    index,
                )
            })
            .collect();
        order_transparent(&mut draws, &blocked);
        draws.into_iter().map(|(_, index)| index).collect()
    })
}

fn sort_native_deferred<T>(queue: &mut [(TransparentDrawKey, T)]) {
    fn partition<T>(mut queue: &mut [(TransparentDrawKey, T)]) {
        while queue.len() > 16 {
            let mut candidates =
                [0, queue.len() / 2, queue.len() - 1].map(|i| queue[i].0.distance_sq);
            candidates.sort_by(f32::total_cmp);
            let pivot = candidates[1];
            let mut left = 0;
            let mut right = queue.len();
            loop {
                while queue[left].0.distance_sq > pivot {
                    left += 1;
                }
                right -= 1;
                while pivot > queue[right].0.distance_sq {
                    right -= 1;
                }
                if left >= right {
                    break;
                }
                queue.swap(left, right);
                left += 1;
            }
            let (lo, hi) = queue.split_at_mut(left);
            if hi.len() <= lo.len() {
                partition(hi);
                queue = lo;
            } else {
                partition(lo);
                queue = hi;
            }
        }
    }

    partition(queue);
    for i in 1..queue.len() {
        let key = queue[i].0.distance_sq;
        let mut j = i;
        while j > 0 && key > queue[j - 1].0.distance_sq {
            j -= 1;
        }
        queue[j..=i].rotate_right(1);
    }
}

fn world_point(world: &Mat44, local: [f32; 3]) -> [f32; 3] {
    let m = world.floats();
    [0, 1, 2].map(|i| m[i][0] * local[0] + m[i][1] * local[1] + m[i][2] * local[2] + m[i][3])
}

fn world_atomic_sphere(world: &Mat44, local: BoundingSphere) -> BoundingSphere {
    let m = world.floats();
    // RenderWare uses the length of the longest transformed basis axis.
    let scale_sq = (0..3)
        .map(|axis| m[0][axis].powi(2) + m[1][axis].powi(2) + m[2][axis].powi(2))
        .fold(0.0, f32::max);
    BoundingSphere {
        center: world.transform_renderware_point(local.center),
        radius: local.radius * renderware_sqrt(scale_sq),
    }
}

fn atomic_sphere_visible(sphere: BoundingSphere, frustum: &Frustum) -> bool {
    let [x, y, z] = sphere.center;
    frustum
        .planes
        .iter()
        .all(|&[nx, ny, nz, d]| nx * x + ny * y + nz * z + d >= -sphere.radius)
}

fn deferred_world_sphere(world: &Mat44, local: BoundingSphere) -> Option<BoundingSphere> {
    if !local.radius.is_finite() || local.radius < 0.0 {
        return None;
    }
    let sphere = world_atomic_sphere(world, local);
    (sphere.radius.is_finite() && sphere.center.iter().all(|v| v.is_finite())).then_some(sphere)
}

fn deferred_sphere_visibility<'a>(
    sphere: BoundingSphere,
    frustum: &Frustum,
    bsp_view: Option<&BspView<'a>>,
) -> (bool, Option<(&'a BspVisibility, Option<u64>)>) {
    let sphere_visible = atomic_sphere_visible(sphere, frustum);
    let tie = bsp_view
        .filter(|_| sphere_visible)
        .and_then(|view| view.first_visible_tie(sphere));
    (sphere_visible && (bsp_view.is_none() || tie.is_some()), tie)
}

fn deferred_frame_in_range(world: &Mat44, eye: [f32; 3], clip_distance: Option<f32>) -> bool {
    clip_distance.is_none_or(|limit| {
        // The native callback measures the atomic frame origin at extended precision.
        // The deferred sort still uses the separate bounding-sphere center.
        let [dx, dy, dz] = [0, 1, 2].map(|i| f64::from(eye[i]) - f64::from(world[i][3]));
        (dz * dz + dy * dy) + dx * dx <= f64::from(limit * limit)
    })
}

/// CPU-side diagnostic for deferred atomic admission before material checks.
pub fn deferred_atomic_geometry(
    scene: &crate::scene::CoreScene,
    camera: &Camera,
    world: &Mat44,
    local: BoundingSphere,
    clip_distance: Option<f32>,
) -> Option<(BoundingSphere, bool, bool, Option<u64>, f32)> {
    let sphere = deferred_world_sphere(world, local)?;
    let frustum = camera.frustum();
    let tree = scene.bsp_visibility();
    let view = tree
        .as_ref()
        .map(|tree| BspView::new(tree, camera, &frustum));
    let (visible, tie) = deferred_sphere_visibility(sphere, &frustum, view.as_ref());
    let eye = camera.transform().position();
    let eye = [eye.x, eye.y, eye.z];
    Some((
        sphere,
        visible,
        deferred_frame_in_range(world, eye, clip_distance),
        tie.and_then(|(_, path)| path),
        distance_sq(sphere.center, eye),
    ))
}

fn distance_sq([x, y, z]: [f32; 3], [eye_x, eye_y, eye_z]: [f32; 3]) -> f32 {
    let (dx, dy, dz) = (x - eye_x, y - eye_y, z - eye_z);
    dx * dx + dy * dy + dz * dz
}

/// Per-frame scratch storage hoisted onto `VulkanRenderingEngine` so each pass
/// reuses the prior frame's capacity instead of allocating fresh `Vec`s every
/// frame.
pub(super) struct FrameScratch {
    pub(super) opaque: Vec<Rc<VulkanRenderObject>>,
    pub(super) cutout: Vec<Rc<VulkanRenderObject>>,
    transparent: Vec<(TransparentDrawKey, TransparentDraw)>,
    deferred_atomic_draws: Vec<Rc<VulkanRenderObject>>,
    pub(super) transparent_ordered: Vec<Rc<VulkanRenderObject>>,
    pub(super) reflection_sun: Vec<Rc<VulkanRenderObject>>,
    reflection_candidates: Vec<CasterCandidate>,
    pub(super) reflection_only: Vec<Rc<VulkanRenderObject>>,
    pub(super) visible_for_prepare: Vec<(Rc<VulkanRenderObject>, PerInstanceUniformBuffer)>,
    caster_candidates_opaque: Vec<CasterCandidate>,
    caster_candidates_cutout: Vec<CasterCandidate>,
    pub(super) shadow_casters: Vec<Vec<Rc<VulkanRenderObject>>>,
    pub(super) shadow_for_prepare: Vec<(Rc<VulkanRenderObject>, PerInstanceUniformBuffer)>,
    pub(super) primary_water: Option<(f32, bool)>,
}

impl FrameScratch {
    #[cfg(test)]
    pub(super) fn transparent_entry_count(&self) -> usize {
        self.transparent.len()
    }

    pub(super) fn new() -> Self {
        Self {
            opaque: Vec::new(),
            cutout: Vec::new(),
            transparent: Vec::new(),
            deferred_atomic_draws: Vec::new(),
            transparent_ordered: Vec::new(),
            reflection_sun: Vec::new(),
            reflection_candidates: Vec::new(),
            reflection_only: Vec::new(),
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
        self.cutout.clear();
        self.transparent.clear();
        self.deferred_atomic_draws.clear();
        self.transparent_ordered.clear();
        self.reflection_sun.clear();
        self.reflection_candidates.clear();
        self.reflection_only.clear();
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
        bsp_visibility: Option<&BspVisibility>,
        water_reflection_far_scale: f32,
        water_reflection_scope: crate::scene::WaterReflectionScope,
    ) {
        self.clear_scene();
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
        let bsp_view = bsp_visibility.map(|tree| BspView::new(tree, camera, &frustum));
        let mut blocked_passes = [false; 256];

        let mut culled_count: u64 = 0;
        let mut total_count: u64 = 0;
        for (entity_idx, entity) in entities.iter().enumerate() {
            let Some(rendering) = entity.get_rendering_component() else {
                continue;
            };
            let world = *entity.world_transform().matrix();
            let (world, crown, tree_lod, wind, shadow_mat, shadow_wind, billboard_caster) =
                if let Some(billboard) = entity.get_component(IBillboardComponent::uuid()) {
                    let transform = entity.transform();
                    let local = transform.borrow();
                    let billboard = billboard.inner::<BillboardComponent>();
                    let crown = billboard
                        .crown_direction(&world, local.matrix())
                        .unwrap_or(Vec3::UP);
                    let visible = billboard.view_matrix(&world, local.matrix(), camera_matrix);
                    let shadow = shadow_basis.as_ref().map_or(world, |light| {
                        billboard.shadow_matrix(&world, local.matrix(), light.matrix())
                    });
                    (
                        visible,
                        crown,
                        billboard.static_lod(),
                        billboard.vertex_wind(&world, local.matrix(), &visible),
                        shadow,
                        shadow_basis
                            .as_ref()
                            .and_then(|_| billboard.vertex_wind(&world, local.matrix(), &shadow)),
                        true,
                    )
                } else {
                    (world, Vec3::UP, false, None, world, None, false)
                };
            let shadow_instance =
                PerInstanceUniformBuffer::_new(&shadow_mat).with_tree_wind(shadow_wind);
            let deferred = rendering.deferred_atomic();
            let first_atomic_draw = self.deferred_atomic_draws.len();
            let atomic_sphere =
                deferred.and_then(|(_, sphere)| deferred_world_sphere(&world, sphere));
            let geometry = atomic_sphere
                .map(|sphere| deferred_sphere_visibility(sphere, &frustum, bsp_view.as_ref()));
            let atomic_visible = if deferred.is_some()
                && !deferred_frame_in_range(
                    &world,
                    camera_world,
                    rendering.deferred_clip_distance(),
                ) {
                Some(false)
            } else {
                geometry.map(|(visible, _)| visible)
            };
            let tie = geometry.and_then(|(_, tie)| tie);
            let native_source = rendering.deferred_queue_owner().and_then(|owner| {
                entity
                    .inner::<crate::scene::CoreEntity>()
                    .deferred_atomic_sync_key()
                    .map(|sync| (owner, sync))
            });
            if let Some(((pass, _), _)) = deferred
                && atomic_visible != Some(false)
                && (atomic_sphere.is_none() || native_source.is_none())
            {
                blocked_passes[pass as usize] = true;
            }
            for (ro_idx, vro) in rendering.vulkan_render_objects().iter().enumerate() {
                if vro.pal5_prelit_opacity_culled() {
                    continue;
                }
                if vro.material().key().depth == DepthMode::Skybox {
                    // Sky is a background, not a world-space occluder or caster.
                    self.visible_for_prepare
                        .push((vro.clone(), PerInstanceUniformBuffer::_new(&world)));
                    self.opaque.push(vro.clone());
                    total_count += 1;
                    continue;
                }
                let world = if vro.material().key().program == ShaderProgram::Pal3SceneSprite {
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
                    vro.update_camera_clip(&world, &eye);
                    if vro.camera_clipped() {
                        continue;
                    }
                }
                total_count += 1;
                let material = vro.material();
                let grass_wind = if material.key().program == ShaderProgram::GrassWind {
                    material.params().uv_scale[0].abs()
                } else {
                    0.0
                };
                let local_bounds = vro.local_aabb();
                let world_aabb = if atomic_visible.is_none() {
                    local_bounds.map(|(min, max)| wind_bounds(&world, min, max, wind, grass_wind))
                } else {
                    None
                };
                let visible = atomic_visible.unwrap_or_else(|| {
                    world_aabb
                        .is_none_or(|(wmin, wmax)| crate::math::aabb_visible(wmin, wmax, &frustum))
                });
                if !visible {
                    culled_count += 1;
                }
                let instance = PerInstanceUniformBuffer::with_crown(&world, crown, tree_lod)
                    .with_tree_wind(wind);
                let blend = material.key().blend;
                if blend == BlendMode::AlphaBlend && material.params().visibility_background {
                    if !visible {
                        self.visible_for_prepare.push((vro.clone(), instance));
                    }
                    self.reflection_sun.push(vro.clone());
                }
                if deferred.is_some() {
                    if visible {
                        self.visible_for_prepare.push((vro.clone(), instance));
                        self.deferred_atomic_draws.push(vro.clone());
                    }
                    continue;
                }
                if let Some(order) = rendering.transparent_order(ro_idx) {
                    if visible {
                        self.visible_for_prepare.push((vro.clone(), instance));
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
                                native_atomic: None,
                            },
                            TransparentDraw::Single(vro.clone()),
                        ));
                    }
                    continue;
                }
                if !visible
                    && !billboard_caster
                    && (matches!(blend, BlendMode::Opaque | BlendMode::AlphaTest)
                        || super::water_reflection::is_harbor_deferred_skin(vro))
                {
                    self.reflection_candidates
                        .push((vro.clone(), world_aabb, instance));
                }
                if shadows_enabled {
                    let candidates = match blend {
                        BlendMode::Opaque => (!material.params().fog_exempt)
                            .then_some(&mut self.caster_candidates_opaque),
                        BlendMode::AlphaTest => Some(&mut self.caster_candidates_cutout),
                        _ if material.params().casts_shadow => {
                            Some(&mut self.caster_candidates_cutout)
                        }
                        _ => None,
                    };
                    if let Some(candidates) = candidates {
                        let caster_aabb = if billboard_caster {
                            local_bounds.map(|(min, max)| {
                                wind_bounds(&shadow_mat, min, max, shadow_wind, grass_wind)
                            })
                        } else {
                            world_aabb
                        };
                        candidates.push((vro.clone(), caster_aabb, shadow_instance));
                    }
                }
                match blend {
                    BlendMode::Opaque => {
                        if visible {
                            self.visible_for_prepare.push((vro.clone(), instance));
                            self.opaque.push(vro.clone());
                        }
                    }
                    BlendMode::AlphaTest => {
                        if visible {
                            self.visible_for_prepare.push((vro.clone(), instance));
                            self.cutout.push(vro.clone());
                        }
                    }
                    BlendMode::AlphaBlend
                    | BlendMode::Additive
                    | BlendMode::Multiply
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
                        if vro.material().key().program
                            == crate::rendering::ShaderProgram::Pal5Water
                            && dist_sq < nearest_water_dist_sq
                        {
                            nearest_water_dist_sq = dist_sq;
                            // Authored Prequel waterX2 stores its reflection plane as a
                            // signed integer. Keep the drawn water at its authored height.
                            let water_y = if material.params().emissive[3] > 1.5 {
                                center[1].trunc()
                            } else {
                                center[1]
                            };
                            let harbor = super::water_reflection::uses_harbor_refraction(vro);
                            self.primary_water = Some((water_y, harbor));
                        }
                        self.visible_for_prepare.push((vro.clone(), instance));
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
                                native_atomic: None,
                            },
                            TransparentDraw::Single(vro.clone()),
                        ));
                    }
                }
            }
            if let Some((order, sphere)) = deferred
                && first_atomic_draw != self.deferred_atomic_draws.len()
            {
                let center = atomic_sphere.map_or_else(
                    || world.transform_renderware_point(sphere.center),
                    |sphere| sphere.center,
                );
                self.transparent.push((
                    TransparentDrawKey::deferred_atomic(
                        order,
                        distance_sq(center, camera_world),
                        entity_idx,
                        native_source.zip(tie.and_then(|(_, path)| path)).map(
                            |((owner, sync), sector)| NativeAtomicOrder {
                                owner,
                                sector,
                                sync,
                            },
                        ),
                    ),
                    TransparentDraw::Atomic(first_atomic_draw..self.deferred_atomic_draws.len()),
                ));
            }
        }
        if let Some((water_y, true)) = self.primary_water
            && water_reflection_scope != crate::scene::WaterReflectionScope::SkyOnly
        {
            let view = super::water_reflection::mirrored_view_matrix(camera, water_y);
            let frustum = if (water_reflection_far_scale - 1.0).abs() > 1e-4 {
                let projection =
                    camera.projection_with_far(camera.far_clip() * water_reflection_far_scale);
                camera.frustum_for_view_and_projection(&view, &projection)
            } else {
                camera.frustum_for_view(&view)
            };
            for (obj, bounds, instance) in self.reflection_candidates.drain(..) {
                if water_reflection_scope == crate::scene::WaterReflectionScope::TerrainOnly
                    && obj.material().key().program != crate::rendering::ShaderProgram::TerrainSplat
                {
                    continue;
                }
                if bounds.is_some_and(|(min, max)| crate::math::aabb_visible(min, max, &frustum)) {
                    self.visible_for_prepare.push((obj.clone(), instance));
                    self.reflection_only.push(obj);
                }
            }
            self.reflection_only
                .sort_unstable_by_key(|obj| material_sort_key(obj));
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

        // Sort opaque and cutout buckets by (MaterialKey, material_ptr) in
        // place so command recording runs in a single zero-allocation pass with
        // minimal pipeline and Set-3 material-params rebinds.
        self.opaque.sort_unstable_by_key(|o| material_sort_key(o));
        self.cutout.sort_unstable_by_key(|o| material_sort_key(o));

        order_transparent(&mut self.transparent, &blocked_passes);
        for (_, draw) in &self.transparent {
            match draw {
                TransparentDraw::Single(ro) => self.transparent_ordered.push(ro.clone()),
                TransparentDraw::Atomic(range) => self
                    .transparent_ordered
                    .extend_from_slice(&self.deferred_atomic_draws[range.clone()]),
            }
        }
        crate::perf::gauge(
            "vulkan.render.transparent_draws",
            self.transparent_ordered.len() as u64,
        );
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
        for (vro, world_aabb, instance) in self
            .caster_candidates_opaque
            .iter()
            .chain(self.caster_candidates_cutout.iter())
        {
            let mut any = false;
            for (list, volume) in self.shadow_casters.iter_mut().zip(volumes) {
                let include = match world_aabb {
                    Some((wmin, wmax)) => volume.intersects_world_aabb(*wmin, *wmax),
                    None => true,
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
    fn deferred_clip_uses_frame_origin_and_includes_exact_distance() {
        let mut world = Mat44::new_identity();
        world[0][3] = 1200.0;
        let local = BoundingSphere {
            center: [-100.0, 0.0, 0.0],
            radius: 5.0,
        };
        let eye = [0.0; 3];
        assert!(deferred_frame_in_range(&world, eye, Some(1200.0)));
        world[1][3] = 0.125;
        assert!(distance_sq(world_atomic_sphere(&world, local).center, eye) < 1200.0_f32.powi(2));
        assert!(!deferred_frame_in_range(&world, eye, Some(1200.0)));
        assert!(deferred_frame_in_range(&world, eye, Some(1800.0)));
        assert!(deferred_frame_in_range(&world, eye, None));
    }

    #[test]
    fn clump_atomic_sphere_includes_tangency_with_nonuniform_scale() {
        let mut world = Mat44::new_identity();
        world[0][0] = 2.0;
        world[1][1] = -3.0;
        world[0][3] = 5.0;
        let local = BoundingSphere {
            center: [-1.0, 1.0, 0.0],
            radius: 1.0,
        };
        let frustum = Frustum {
            planes: [[-1.0, 0.0, 0.0, 0.0]; 6],
        };
        let tangent = world_atomic_sphere(&world, local);
        assert_eq!(tangent.center, [3.0, -3.0, 0.0]);
        assert!(atomic_sphere_visible(tangent, &frustum));
        world[0][3] += 0.001;
        assert!(!atomic_sphere_visible(
            world_atomic_sphere(&world, local),
            &frustum
        ));
    }

    #[test]
    fn clump_atomic_sphere_uses_renderware_scale_at_the_frustum_edge() {
        let local = BoundingSphere {
            center: [0.0; 3],
            radius: 1.0,
        };
        let frustum = Frustum {
            planes: [[-1.0, 0.0, 0.0, 0.0]; 6],
        };
        for (axis_scale, native_radius_bits) in [(1.05, 0x3f866702), (1.1, 0x3f8ccc38)] {
            let mut world = Mat44::new_identity();
            world[1][1] = axis_scale;
            world[0][3] = f32::from_bits(native_radius_bits);
            assert!(atomic_sphere_visible(
                world_atomic_sphere(&world, local),
                &frustum
            ));

            world[0][3] = f32::from_bits(native_radius_bits + 1);
            assert!(!atomic_sphere_visible(
                world_atomic_sphere(&world, local),
                &frustum
            ));
        }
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
            native_atomic: None,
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
    fn clump_culling_and_distance_key_share_the_renderware_point_order() {
        let mut frame = Mat44::new_identity();
        frame[0] = [1.0, 1.0, 1.0, -16_777_216.0];
        let sphere = world_atomic_sphere(
            &frame,
            BoundingSphere {
                center: [16_777_216.0, 1.0, 1.0],
                radius: 1.0,
            },
        );
        assert_eq!(sphere.center, [2.0, 1.0, 1.0]);
        assert_eq!(distance_sq(sphere.center, [0.0; 3]), 6.0);
        assert!(atomic_sphere_visible(
            sphere,
            &Frustum {
                planes: [[1.0, 0.0, 0.0, -2.0]; 6],
            },
        ));
    }

    #[test]
    fn complete_owner_queue_rebuilds_bsp_enqueue_and_native_tie_permutation() {
        let owner = Rc::new(());
        let draws = |count: usize| {
            (0..count)
                .rev()
                .map(|i| {
                    let key = TransparentDrawKey {
                        depth_writing: false,
                        render_last: true,
                        after_water: false,
                        order: Some((8, i as u64)),
                        distance_sorted_effect: true,
                        distance_sq: (i % 3) as f32,
                        entity: 0,
                        object: 0,
                        native_atomic: Some(NativeAtomicOrder {
                            owner: owner.clone(),
                            sector: (i / 9) as u64,
                            sync: (1, 0, (8 - i % 9) as u32),
                        }),
                    };
                    (key, i)
                })
                .collect::<Vec<_>>()
        };
        let blocked = [false; 256];
        let indices = |entries: &[(TransparentDrawKey, usize)]| {
            entries.iter().map(|(_, i)| *i).collect::<Vec<_>>()
        };
        let mut small = draws(16);
        order_transparent(&mut small, &blocked);
        assert_eq!(
            indices(&small),
            [2, 5, 8, 11, 14, 1, 4, 7, 10, 13, 0, 3, 6, 9, 12, 15]
        );

        let native = [14, 2, 11, 5, 8, 16, 13, 10, 7, 4, 1, 9, 6, 12, 3, 15, 0];
        let fallback = [2, 5, 8, 11, 14, 1, 4, 7, 10, 13, 16, 0, 3, 6, 9, 12, 15];
        let mut complete = draws(17);
        order_transparent(&mut complete, &blocked);
        assert_eq!(indices(&complete), native);

        let mut transposed = draws(17);
        let positions = [1, 12].map(|id| transposed.iter().position(|row| row.1 == id).unwrap());
        let [a, b] = transposed.get_disjoint_mut(positions).unwrap();
        std::mem::swap(&mut a.0.native_atomic, &mut b.0.native_atomic);
        order_transparent(&mut transposed, &blocked);
        // Both retail drains move row 5 ahead of row 11 without changing either row's input.
        assert_eq!(
            indices(&transposed),
            [14, 2, 5, 11, 8, 16, 13, 1, 10, 7, 4, 9, 6, 3, 12, 15, 0]
        );

        let mut mixed = draws(17);
        mixed[0].0.native_atomic.as_mut().unwrap().owner = Rc::new(());
        order_transparent(&mut mixed, &blocked);
        assert_eq!(indices(&mixed), fallback);
        let mut blocked = blocked;
        blocked[8] = true;
        order_transparent(&mut complete, &blocked);
        assert_eq!(indices(&complete), fallback);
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
                native_atomic: None,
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
}
