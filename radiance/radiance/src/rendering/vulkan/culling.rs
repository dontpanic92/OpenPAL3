use std::rc::Rc;

use crosscom::ComRc;

use super::{
    render_object::VulkanRenderObject,
    shadow_map::{
        CASCADE_COUNT, CASCADE_SPLIT_LAMBDA, CascadeVolume, SHADOW_FAR_CAP, cascade_view_proj,
        cascade_volume, light_basis,
    },
    uniform_buffers::PerInstanceUniformBuffer,
};
use crate::{
    comdef::{IBillboardComponent, IEntity, IEntityExt},
    components::billboard::{BillboardComponent, TreeWind},
    math::{Mat44, Vec3},
    rendering::{BlendMode, DepthMode, RenderObject, ShaderProgram},
    scene::Camera,
};

type CasterCandidate = (
    Rc<VulkanRenderObject>,
    Option<([f32; 3], [f32; 3])>,
    PerInstanceUniformBuffer,
);

#[inline]
fn material_sort_key(obj: &VulkanRenderObject) -> (bool, u8, u8, u8, u8, usize) {
    let mat = obj.material();
    let key = mat.key();
    (
        key.depth != DepthMode::Skybox,
        key.program as u8,
        key.blend as u8,
        key.depth as u8,
        key.cull as u8,
        mat as *const _ as usize,
    )
}

/// Per-frame scratch storage hoisted onto `VulkanRenderingEngine` so each pass
/// reuses the prior frame's capacity instead of allocating fresh `Vec`s every
/// frame.
pub(super) struct FrameScratch {
    pub(super) opaque: Vec<Rc<VulkanRenderObject>>,
    pub(super) cutout: Vec<Rc<VulkanRenderObject>>,
    transparent: Vec<(f32, usize, usize, Rc<VulkanRenderObject>)>,
    pub(super) transparent_ordered: Vec<Rc<VulkanRenderObject>>,
    pub(super) visible_for_prepare: Vec<(Rc<VulkanRenderObject>, PerInstanceUniformBuffer)>,
    caster_candidates_opaque: Vec<CasterCandidate>,
    caster_candidates_cutout: Vec<CasterCandidate>,
    pub(super) shadow_casters: Vec<Vec<Rc<VulkanRenderObject>>>,
    pub(super) shadow_for_prepare: Vec<(Rc<VulkanRenderObject>, PerInstanceUniformBuffer)>,
    pub(super) caster_band: Option<(f32, f32)>,
    pub(super) primary_water_y: Option<f32>,
}

impl FrameScratch {
    pub(super) fn new() -> Self {
        Self {
            opaque: Vec::new(),
            cutout: Vec::new(),
            transparent: Vec::new(),
            transparent_ordered: Vec::new(),
            visible_for_prepare: Vec::new(),
            caster_candidates_opaque: Vec::new(),
            caster_candidates_cutout: Vec::new(),
            shadow_casters: (0..CASCADE_COUNT).map(|_| Vec::new()).collect(),
            shadow_for_prepare: Vec::new(),
            caster_band: None,
            primary_water_y: None,
        }
    }

    pub(super) fn clear_scene(&mut self) {
        self.opaque.clear();
        self.cutout.clear();
        self.transparent.clear();
        self.transparent_ordered.clear();
        self.visible_for_prepare.clear();
        self.caster_candidates_opaque.clear();
        self.caster_candidates_cutout.clear();
        self.shadow_for_prepare.clear();
        self.caster_band = None;
        self.primary_water_y = None;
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
        shadow_sun: Option<Vec3>,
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
        let cam_fwd = {
            let m = camera.transform().matrix().floats();
            let f = Vec3::new(-m[0][2], -m[1][2], -m[2][2]);
            Vec3::normalized(&f)
        };
        let mut band_near = f32::MAX;
        let mut band_far = f32::MIN;
        let mut nearest_water_dist_sq = f32::INFINITY;
        let band_min_depth = camera.near_clip().max(1.0);
        let frustum = camera.frustum();

        let mut culled_count: u64 = 0;
        let mut total_count: u64 = 0;
        for (entity_idx, entity) in entities.iter().enumerate() {
            let Some(rendering) = entity.get_rendering_component() else {
                continue;
            };
            let world = *entity.world_transform().matrix();
            let (crown, tree_lod, wind, shadow_mat, shadow_wind, light_facing_shadow) =
                if let Some(billboard) = entity.get_component(IBillboardComponent::uuid()) {
                    let transform = entity.transform();
                    let local = transform.borrow();
                    let billboard = billboard.inner::<BillboardComponent>();
                    let crown = billboard
                        .crown_direction(&world, local.matrix())
                        .unwrap_or(Vec3::UP);
                    let shadow = shadow_basis.as_ref().map_or(world, |light| {
                        billboard.shadow_matrix(&world, local.matrix(), light.matrix())
                    });
                    (
                        crown,
                        billboard.static_lod(),
                        billboard.vertex_wind(&world, local.matrix(), &world),
                        shadow,
                        shadow_basis
                            .as_ref()
                            .and_then(|_| billboard.vertex_wind(&world, local.matrix(), &shadow)),
                        billboard.casts_light_facing_shadow(),
                    )
                } else {
                    (Vec3::UP, false, None, world, None, false)
                };
            let shadow_instance =
                PerInstanceUniformBuffer::_new(&shadow_mat).with_tree_wind(shadow_wind);
            for (ro_idx, vro) in rendering.vulkan_render_objects().iter().enumerate() {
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
                vro.update_camera_clip(&world, &eye);
                if vro.camera_clipped() {
                    continue;
                }
                total_count += 1;
                let world_aabb = vro
                    .local_aabb()
                    .map(|(lmin, lmax)| wind_bounds(&world, lmin, lmax, wind));
                let visible = match world_aabb {
                    Some((wmin, wmax)) => crate::math::aabb_visible(wmin, wmax, &frustum),
                    None => true,
                };
                if !visible {
                    culled_count += 1;
                }
                let caster_aabb = if shadows_enabled && light_facing_shadow {
                    vro.local_aabb()
                        .map(|(lmin, lmax)| wind_bounds(&shadow_mat, lmin, lmax, shadow_wind))
                } else {
                    world_aabb
                };
                let instance = PerInstanceUniformBuffer::with_crown(&world, crown, tree_lod)
                    .with_tree_wind(wind);
                match vro.material().key().blend {
                    BlendMode::Opaque => {
                        let casts = shadows_enabled && !vro.material().params().fog_exempt;
                        if casts {
                            self.caster_candidates_opaque.push((
                                vro.clone(),
                                caster_aabb,
                                shadow_instance,
                            ));
                        }
                        if visible {
                            if casts {
                                accumulate_caster_band(
                                    caster_aabb,
                                    &camera_world,
                                    &cam_fwd,
                                    band_min_depth,
                                    &mut band_near,
                                    &mut band_far,
                                );
                            }
                            self.visible_for_prepare.push((vro.clone(), instance));
                            self.opaque.push(vro.clone());
                        }
                    }
                    BlendMode::AlphaTest => {
                        if shadows_enabled {
                            self.caster_candidates_cutout.push((
                                vro.clone(),
                                caster_aabb,
                                shadow_instance,
                            ));
                        }
                        if visible {
                            if shadows_enabled {
                                accumulate_caster_band(
                                    caster_aabb,
                                    &camera_world,
                                    &cam_fwd,
                                    band_min_depth,
                                    &mut band_near,
                                    &mut band_far,
                                );
                            }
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
                        if shadows_enabled
                            && (visible || light_facing_shadow)
                            && vro.material().params().casts_shadow
                        {
                            self.caster_candidates_cutout.push((
                                vro.clone(),
                                caster_aabb,
                                shadow_instance,
                            ));
                            if visible {
                                accumulate_caster_band(
                                    caster_aabb,
                                    &camera_world,
                                    &cam_fwd,
                                    band_min_depth,
                                    &mut band_near,
                                    &mut band_far,
                                );
                            }
                        }
                        if !visible {
                            continue;
                        }
                        let c = vro.local_centroid();
                        let m = world.floats();
                        let wx = m[0][0] * c[0] + m[0][1] * c[1] + m[0][2] * c[2] + m[0][3];
                        let wy = m[1][0] * c[0] + m[1][1] * c[1] + m[1][2] * c[2] + m[1][3];
                        let wz = m[2][0] * c[0] + m[2][1] * c[1] + m[2][2] * c[2] + m[2][3];
                        let dx = wx - camera_world[0];
                        let dy = wy - camera_world[1];
                        let dz = wz - camera_world[2];
                        let dist_sq = dx * dx + dy * dy + dz * dz;
                        if vro.material().key().program
                            == crate::rendering::ShaderProgram::Pal5Water
                            && dist_sq < nearest_water_dist_sq
                        {
                            nearest_water_dist_sq = dist_sq;
                            self.primary_water_y = Some(wy);
                        }
                        self.visible_for_prepare.push((vro.clone(), instance));
                        self.transparent
                            .push((dist_sq, entity_idx, ro_idx, vro.clone()));
                    }
                }
            }
        }
        crate::perf::gauge("vulkan.render.total_vros", total_count);
        crate::perf::gauge("vulkan.render.culled_vros", culled_count);
        crate::perf::gauge("vulkan.render.opaque_draws", self.opaque.len() as u64);
        crate::perf::gauge("vulkan.render.cutout_draws", self.cutout.len() as u64);
        crate::perf::gauge(
            "vulkan.render.transparent_draws",
            self.transparent.len() as u64,
        );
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

        self.transparent.sort_by(|a, b| {
            a.3.material()
                .params()
                .render_last
                .cmp(&b.3.material().params().render_last)
                .then_with(|| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal))
                .then(a.1.cmp(&b.1))
                .then(a.2.cmp(&b.2))
        });
        self.transparent_ordered
            .extend(self.transparent.iter().map(|(_, _, _, ro)| ro.clone()));

        if shadows_enabled && band_far > band_near {
            self.caster_band = Some((band_near.max(0.0), band_far));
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
        for (vro, world_aabb, instance) in self
            .caster_candidates_opaque
            .iter()
            .chain(self.caster_candidates_cutout.iter())
        {
            let mut any = false;
            for (cascade, list) in self.shadow_casters.iter_mut().enumerate() {
                let include = match world_aabb {
                    Some((wmin, wmax)) => volumes[cascade].intersects_world_aabb(*wmin, *wmax),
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
pub(super) fn compute_cascades(
    camera: &Camera,
    sun_dir: Vec3,
    caster_band: Option<(f32, f32)>,
) -> (
    [Mat44; CASCADE_COUNT],
    [f32; CASCADE_COUNT],
    [CascadeVolume; CASCADE_COUNT],
) {
    let cm = camera.transform().matrix();
    let cm = cm.floats();
    let cam_pos = Vec3::new(cm[0][3], cm[1][3], cm[2][3]);
    let right = Vec3::normalized(&Vec3::new(cm[0][0], cm[1][0], cm[2][0]));
    let up = Vec3::normalized(&Vec3::new(cm[0][1], cm[1][1], cm[2][1]));
    let fwd = Vec3::normalized(&Vec3::new(-cm[0][2], -cm[1][2], -cm[2][2]));

    let pm = camera.projection_matrix().floats();
    let tan_h = 1.0 / pm[0][0];
    let tan_v = 1.0 / pm[1][1];

    let cam_near = camera.near_clip().max(1.0);
    let cam_far = camera.far_clip().min(SHADOW_FAR_CAP).max(cam_near + 1.0);
    let (near, far) = match caster_band {
        Some((band_near, band_far)) if band_far > band_near => {
            let margin = (band_far - band_near) * 0.05;
            let n = (band_near - margin).max(cam_near);
            let f = (band_far + margin).min(cam_far).max(n + 1.0);
            (n, f)
        }
        _ => (cam_near, cam_far),
    };

    let mut splits = [0.0f32; CASCADE_COUNT];
    for i in 0..CASCADE_COUNT {
        let p = (i + 1) as f32 / CASCADE_COUNT as f32;
        let log = near * (far / near).powf(p);
        let uniform = near + (far - near) * p;
        splits[i] = CASCADE_SPLIT_LAMBDA * log + (1.0 - CASCADE_SPLIT_LAMBDA) * uniform;
    }

    let slice_corners = |n: f32, f: f32| -> [Vec3; 8] {
        let mut corners = [Vec3::new_zeros(); 8];
        for (k, &d) in [n, f].iter().enumerate() {
            let center = Vec3::add(&cam_pos, &Vec3::scalar_mul(d, &fwd));
            let hw = d * tan_h;
            let hv = d * tan_v;
            let rx = Vec3::scalar_mul(hw, &right);
            let uy = Vec3::scalar_mul(hv, &up);
            let base = k * 4;
            corners[base] = Vec3::add(&Vec3::add(&center, &rx), &uy);
            corners[base + 1] = Vec3::add(&Vec3::sub(&center, &rx), &uy);
            corners[base + 2] = Vec3::add(&Vec3::add(&center, &rx), &Vec3::scalar_mul(-1.0, &uy));
            corners[base + 3] = Vec3::add(&Vec3::sub(&center, &rx), &Vec3::scalar_mul(-1.0, &uy));
        }
        corners
    };

    let mut matrices = [Mat44::new_identity(); CASCADE_COUNT];
    let mut volumes = [CascadeVolume {
        view: Mat44::new_identity(),
        radius: 1.0,
        near: 1.0,
        far: 1.0,
    }; CASCADE_COUNT];
    let mut last = near;
    for i in 0..CASCADE_COUNT {
        let corners = slice_corners(last, splits[i]);
        volumes[i] = cascade_volume(&corners, sun_dir);
        matrices[i] = cascade_view_proj(&corners, sun_dir);
        last = splits[i];
    }

    (matrices, splits, volumes)
}

fn wind_bounds(
    model: &Mat44,
    min: [f32; 3],
    max: [f32; 3],
    wind: Option<TreeWind>,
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
    (min, max)
}

fn accumulate_caster_band(
    world_aabb: Option<([f32; 3], [f32; 3])>,
    camera_world: &[f32; 3],
    cam_fwd: &Vec3,
    min_depth: f32,
    band_near: &mut f32,
    band_far: &mut f32,
) {
    const SKYBOX_EXTENT: f32 = 3000.0;
    let Some((wmin, wmax)) = world_aabb else {
        return;
    };
    let ex = wmax[0] - wmin[0];
    let ey = wmax[1] - wmin[1];
    let ez = wmax[2] - wmin[2];
    if ex.max(ey).max(ez) > SKYBOX_EXTENT {
        return;
    }
    for &cx in &[wmin[0], wmax[0]] {
        for &cy in &[wmin[1], wmax[1]] {
            for &cz in &[wmin[2], wmax[2]] {
                let d = Vec3::new(
                    cx - camera_world[0],
                    cy - camera_world[1],
                    cz - camera_world[2],
                );
                let depth = Vec3::dot(&d, cam_fwd);
                if depth < min_depth {
                    continue;
                }
                if depth < *band_near {
                    *band_near = depth;
                }
                if depth > *band_far {
                    *band_far = depth;
                }
            }
        }
    }
}
