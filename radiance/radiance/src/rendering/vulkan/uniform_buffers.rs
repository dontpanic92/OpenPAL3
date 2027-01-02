#[cfg(vulkan)]
use super::shadow_map::{CASCADE_BLEND_FRACTION, CASCADE_COUNT};
#[cfg(wgpu_web)]
const CASCADE_COUNT: usize = 3;
#[cfg(wgpu_web)]
const CASCADE_BLEND_FRACTION: f32 = 0.12;
use crate::components::billboard::TreeWind;
use crate::math::{Mat44, Vec3};
use crate::scene::SceneLightShading;
use std::sync::Mutex;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct PerInstanceUniformBuffer {
    model: Mat44,
    instance_light_pos: [[f32; 4]; 2],
    instance_light_diffuse: [[f32; 4]; 2],
    instance_light_ambient: [[f32; 4]; 2],
    instance_light_attenuation: [[f32; 4]; 2],
    crown_direction: [f32; 4],
    tree_root_extent: [f32; 4],
    tree_wind: [f32; 4],
    quad_eye_depth: [f32; 4],
}

impl PerInstanceUniformBuffer {
    pub fn _new(model: &Mat44) -> Self {
        Self::with_crown(model, Vec3::UP, false)
    }

    pub fn with_crown(model: &Mat44, direction: Vec3, tree_lod: bool) -> Self {
        Self {
            model: *model,
            instance_light_pos: [[0.; 4]; 2],
            instance_light_diffuse: [[0.; 4]; 2],
            instance_light_ambient: [[0.; 4]; 2],
            instance_light_attenuation: [[0.; 4]; 2],
            crown_direction: [
                direction.x,
                direction.y,
                direction.z,
                if tree_lod { 1.0 } else { 0.0 },
            ],
            tree_root_extent: [0.; 4],
            tree_wind: [0.; 4],
            quad_eye_depth: [0., 0., -1., 0.],
        }
    }

    pub(crate) fn with_quad_eye_depth(mut self, eye_depth: [f32; 4]) -> Self {
        self.quad_eye_depth = eye_depth;
        self
    }

    pub(super) fn with_weighted_palette(mut self, base: u32, influence_count: u32) -> Self {
        self.quad_eye_depth = [
            f32::from_bits(base),
            f32::from_bits(influence_count),
            0.,
            0.,
        ];
        self
    }

    pub(crate) fn with_tree_wind(mut self, wind: Option<TreeWind>) -> Self {
        if let Some(TreeWind {
            root,
            anchor_extent,
            direction,
        }) = wind
        {
            self.tree_root_extent = [root.x, root.y, root.z, anchor_extent];
            self.tree_wind = [direction.x, direction.y, direction.z, 1.0];
        }
        self
    }

    pub fn model(&self) -> &Mat44 {
        &self.model
    }

    pub(super) fn hash_capture_state(&self, hasher: &mut impl std::hash::Hasher) {
        use std::hash::Hash;

        for row in self
            .model
            .floats()
            .iter()
            .chain(&self.instance_light_pos)
            .chain(&self.instance_light_diffuse)
            .chain(&self.instance_light_ambient)
            .chain(&self.instance_light_attenuation)
            .chain([
                &self.crown_direction,
                &self.tree_root_extent,
                &self.tree_wind,
                &self.quad_eye_depth,
            ])
        {
            row.map(f32::to_bits).hash(hasher);
        }
    }

    pub fn with_instance_lights(mut self, lights: [Option<SceneLightShading>; 2]) -> Self {
        for (slot, light) in lights.into_iter().enumerate() {
            let Some(light) = light else { continue };
            let [r, g, b] = light.diffuse;
            let [ar, ag, ab] = light.ambient;
            let [a0, a1, a2] = light.attenuation;
            self.instance_light_pos[slot] =
                [light.position.x, light.position.y, light.position.z, 1.];
            self.instance_light_diffuse[slot] = [r, g, b, 0.];
            self.instance_light_ambient[slot] = [ar, ag, ab, 0.];
            self.instance_light_attenuation[slot] = [a0, a1, a2, 0.];
        }
        self
    }
}

pub struct DynamicUniformBufferManager {
    alignment: u64,
    usage: Mutex<Vec<bool>>,
}

impl DynamicUniformBufferManager {
    /// Global model-slot ID capacity. Each render object reserves normal
    /// and shadow IDs. Submission slots allocate their GPU storage on demand.
    ///
    /// PAL4 scenes are big (~1500 render objects each), and during
    /// the brief window where a new scene is built before the old
    /// `Pal4Scene` is dropped, two scenes' worth of UBOs are live
    /// simultaneously. With the previous cap of 10240 the planner
    /// reliably reached ~7 scene transitions before the
    /// `allocate_buffer` panic — small enough that PAL4 chapter
    /// progression hit the wall mid-plot (e.g. Q01 → M01 → M02 →
    /// Q02 → M03 → Q03 panicked on the Q03 BSP load).
    ///
    /// 65536 gives us headroom for the full PAL4 playthrough and
    /// costs only a usage bitmask until frame-owned GPU buffers grow
    /// to the highest live ID (usually far below this limit). The
    /// underlying leak (something is holding the old `Pal4Scene`'s
    /// entities longer than expected) is unfixed; this is a
    /// pragmatic cap bump, not a real fix.
    const POOL_SIZE: u32 = 65536;

    pub fn new(min_alignment: u64) -> Self {
        let alignment = (std::mem::size_of::<PerInstanceUniformBuffer>() as u64)
            .next_multiple_of(min_alignment);
        Self {
            alignment,
            usage: Mutex::new(vec![false; Self::POOL_SIZE as usize]),
        }
    }

    pub fn allocate_buffer(&self) -> usize {
        let mut usage = self.usage.lock().unwrap();
        for i in 0..usage.len() {
            if !usage[i] {
                usage[i] = true;
                return i;
            }
        }

        let id = usage.len();
        usage.push(true);
        id
    }

    pub fn alignment(&self) -> u64 {
        self.alignment
    }

    pub fn deallocate_buffer(&self, id: usize) {
        let mut usage = self.usage.lock().unwrap();
        usage[id] = false;
    }

    /// Number of UBO slots currently marked in-use. Walks the usage
    /// bitmask (O(pool_size)), so cheap-but-not-free — callers should
    /// only invoke this once per frame at most. Returns a snapshot;
    /// concurrent allocations or releases will not be observed.
    pub fn allocated_slots(&self) -> usize {
        let usage = self.usage.lock().unwrap();
        usage.iter().filter(|&&u| u).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_uniform_buffer_manager_grows_past_initial_pool_size() {
        let mgr = DynamicUniformBufferManager::new(64);
        let initial = DynamicUniformBufferManager::POOL_SIZE as usize;
        for expected in 0..=initial {
            assert_eq!(mgr.allocate_buffer(), expected);
        }
        assert_eq!(mgr.allocated_slots(), initial + 1);
        mgr.deallocate_buffer(42);
        assert_eq!(mgr.allocate_buffer(), 42);
    }

    #[test]
    fn harbor_reflection_sky_extends_only_the_depth_range() {
        let camera = crate::scene::Camera::new_with_params(0.7, 16.0 / 9.0, 10.0, 5_000.0);
        let world = camera.projection_matrix();
        let sky = PerFrameUniformBuffer::for_harbor_reflection_sky(
            &Mat44::new_identity(),
            world,
            camera.near_clip(),
        );
        for row in [0, 1, 3] {
            assert_eq!(sky.projection[row], world[row]);
        }
        let ndc_depth = |p: &Mat44, eye_z: f32| (p[2][2] * eye_z + p[2][3]) / -eye_z;
        assert!((ndc_depth(&sky.projection, -10.0) + 1.0).abs() < 1e-6);
        assert!((ndc_depth(&sky.projection, -50_000.0) - 1.0).abs() < 1e-6);
        assert!(ndc_depth(&sky.projection, -20_000.0) < 1.0);
        assert!(ndc_depth(world, -20_000.0) > 1.0);
    }

    #[test]
    fn reflected_world_can_apply_secondary_fog_without_an_atlas() {
        let identity = Mat44::new_identity();
        let mut world = PerFrameUniformBuffer::new(&identity, &identity);
        let fog = crate::scene::Fog::new([0.2, 0.4, 0.6], 100.0, 900.0);
        world.set_reflection_fog(None, Some(fog), false);
        assert_eq!(world.fog_params, [0.0, 100.0, 900.0, 1.0]);

        world.set_reflection_fog(None, Some(fog), true);
        assert_eq!(world.fog_params, [1.0, 100.0, 900.0, 0.0]);
        assert_eq!(world.fog_color, [0.2, 0.4, 0.6, 0.0]);
        assert_eq!(world.shadow_params[0], 0.0);

        world.set_reflection_fog(None, None, true);
        assert_eq!(world.fog_params, [0.0; 4]);
    }

    #[test]
    fn material_params_gpu_packs_misc_uv_skin_and_custom_flags() {
        let params = crate::rendering::MaterialParams {
            tint: [0.1, 0.2, 0.3, 0.4],
            alpha_ref: 0.25,
            intensity: 1.75,
            ambient_floor: 0.125,
            fog_exempt: true,
            uv_scale: [2.0, 3.0],
            uv_offset: [0.5, -0.5],
            ambient: [0.6, 0.7, 0.8, 0.9],
            emissive: [0.9, 0.8, 0.7, 0.6],
            ambient_override: Some([0.2, 0.4, 0.6]),
            uses_vertex_color: true,
            custom_opacity: Some(0.35),
            shadow_alpha_ref: 0.8,
            ..Default::default()
        };
        let gpu = MaterialParamsGpu::from_params(&params);
        assert_eq!(gpu.tint, [0.1, 0.2, 0.3, 0.4]);
        assert_eq!(gpu.misc, [0.25, 1.75, 0.125, 1.0]);
        assert_eq!(gpu.uv_xform, [2.0, 3.0, 0.5, -0.5]);
        assert_eq!(gpu.ambient, [0.6, 0.7, 0.8, 0.9]);
        assert_eq!(gpu.emissive, [0.2, 0.4, 0.6, -1.0]);
        assert_eq!(gpu.custom_flags, [1.0, 0.35, 0.0, 0.0]);
        assert_eq!(gpu.shadow, [0.8, 0.0, 0.0, 0.0]);
    }
}

#[repr(C)]
pub struct PerFrameUniformBuffer {
    view: Mat44,
    projection: Mat44,
    /// `xyz` = ambient color, `w` = active light count (as f32).
    ambient: [f32; 4],
    /// World-space light positions (`xyz`; `w` = outer attenuation radius).
    /// Only the first `ambient.w` entries are meaningful.
    light_pos: [[f32; 4]; MAX_SCENE_LIGHTS],
    /// Light colors (`rgb`; `w` = inner attenuation radius), paired with
    /// `light_pos`.
    light_color: [[f32; 4]; MAX_SCENE_LIGHTS],
    /// Directional sun light. `xyz` = unit direction from surface toward the
    /// sun; `w` = enabled flag (`1.0` when a sun is present, else `0.0`).
    sun_dir: [f32; 4],
    /// Directional sun color (`rgb`; `w` reserved).
    sun_color: [f32; 4],
    /// Per-cascade sun light-space view-projections (world → shadow-map clip
    /// space), Vulkan clip remap folded in. Meaningful only when
    /// `shadow_params.x >= 0.5`. Index with the cascade selected by view-space
    /// depth.
    light_view_proj: [Mat44; CASCADE_COUNT],
    /// View-space far-edge depth of each cascade (positive, increasing). The
    /// lit shaders pick the first cascade whose split `>=` the fragment's
    /// view-space depth. Lane `w` is spare.
    cascade_splits: [f32; 4],
    /// Shadow sampling parameters: `x` = enabled flag (`1.0`/`0.0`),
    /// `y` = depth-compare bias, `z` = shadow-map texel size (`1 / size`),
    /// `w` = PCF kernel radius (in texels).
    shadow_params: [f32; 4],
    /// Linear distance fog color (`rgb`; `w` reserved). Meaningful only when
    /// `fog_params.x >= 0.5`.
    fog_color: [f32; 4],
    /// Linear distance fog parameters: `x` = enabled flag (`1.0`/`0.0`),
    /// `y` = fog start (view-space depth), `z` = fog end (view-space depth),
    /// `w` reserved.
    fog_params: [f32; 4],
    /// Animation clock: `x` = elapsed time in seconds since engine start
    /// (monotonic, wrapped to a large period to keep precision), `y` = PAL3
    /// emissive factor, `z` = harbor pass mode (1 = finite-depth sky,
    /// 2 = clip terrain), `w` = terrain clip height when `z` is 2.
    /// Appended so the std140 offsets of every
    /// pre-existing field — which the lit/terrain/simple shaders declare up
    /// to `fogParams` — are unchanged.
    time_params: [f32; 4],
    custom_fog_params: [f32; 4],
    custom_fog_color: [f32; 4],
    grass_color: [f32; 4],
    water_time: [f32; 4],
    custom_params: [[f32; 4]; 5],
}

/// Maximum point lights exposed through the generic per-frame array. PAL3's
/// native-effect shaders use the separate ranked per-instance lights.
pub const MAX_SCENE_LIGHTS: usize = 16;

impl PerFrameUniformBuffer {
    pub(super) fn for_harbor_reflection_sky(view: &Mat44, projection: &Mat44, near: f32) -> Self {
        Self::for_harbor_background(view, projection, near)
    }

    fn for_harbor_background(view: &Mat44, projection: &Mat44, near: f32) -> Self {
        let far = 50_000.0;
        let mut projection = *projection;
        projection[2][2] = -(far + near) / (far - near);
        projection[2][3] = -2.0 * near * far / (far - near);
        let mut frame = Self::new(view, &projection);
        frame.time_params[2] = 1.0;
        frame
    }

    pub(super) fn for_harbor_scatter(&self, near: f32) -> Self {
        Self::for_harbor_background(&self.view, &self.projection, near)
    }

    pub(super) fn set_harbor_reflection_world_clip(&mut self, water_y: f32) {
        self.time_params[2] = 2.0;
        self.time_params[3] = water_y;
    }

    pub fn new(view: &Mat44, projection: &Mat44) -> Self {
        Self {
            view: *view,
            projection: *projection,
            ambient: [0.0; 4],
            light_pos: [[0.0; 4]; MAX_SCENE_LIGHTS],
            light_color: [[0.0; 4]; MAX_SCENE_LIGHTS],
            sun_dir: [0.0; 4],
            sun_color: [0.0; 4],
            light_view_proj: [Mat44::new_identity(); CASCADE_COUNT],
            cascade_splits: [0.0; 4],
            shadow_params: [0.0; 4],
            fog_color: [0.0; 4],
            fog_params: [0.0; 4],
            time_params: [0.0; 4],
            custom_fog_params: [0.0; 4],
            custom_fog_color: [0.0; 4],
            grass_color: [1.0; 4],
            water_time: [0.0; 4],
            custom_params: [[0.0; 4]; 5],
        }
    }

    pub(super) fn set_custom_params(&mut self, params: [[f32; 4]; 5]) {
        self.custom_params = params;
    }

    /// Stamp the ambient term and up to [`MAX_SCENE_LIGHTS`] point lights
    /// (position + color + `[inner, outer]` attenuation range) into the
    /// per-frame UBO. The range is packed into the otherwise-unused `w` lanes:
    /// outer radius in `light_pos.w`, inner radius in `light_color.w`.
    pub fn set_lighting(&mut self, ambient: [f32; 3], lights: &[([f32; 3], [f32; 3], [f32; 2])]) {
        let count = lights.len().min(MAX_SCENE_LIGHTS);
        self.ambient = [ambient[0], ambient[1], ambient[2], count as f32];
        for (i, (pos, color, range)) in lights.iter().take(count).enumerate() {
            let inner = range[0];
            let outer = range[1];
            self.light_pos[i] = [pos[0], pos[1], pos[2], outer];
            self.light_color[i] = [color[0], color[1], color[2], inner];
        }
    }

    /// Stamp the directional sun light into the per-frame UBO. `direction` is
    /// the unit vector from a surface toward the sun; `color` is its linear
    /// RGB intensity. Passing `None` disables the directional term
    /// (`sun_dir.w = 0`).
    pub fn set_sun(&mut self, sun: Option<([f32; 3], [f32; 3])>) {
        match sun {
            Some((dir, color)) => {
                self.sun_dir = [dir[0], dir[1], dir[2], 1.0];
                self.sun_color = [color[0], color[1], color[2], 0.0];
            }
            None => {
                self.sun_dir = [0.0; 4];
                self.sun_color = [0.0; 4];
            }
        }
    }

    /// Stamp the directional CSM's per-cascade light-space matrices, cascade
    /// split depths, and sampling parameters into the per-frame UBO.
    /// `Some((matrices, splits, params))` enables shadow sampling; `None`
    /// disables it (`shadow_params.x = 0`), leaving the matrices at identity.
    /// `params` lanes: `[enabled, bias, 1/size, pcf_radius]` (the supplied
    /// `enabled` lane is overwritten with `1.0` here).
    pub fn set_shadow(
        &mut self,
        shadow: Option<([Mat44; CASCADE_COUNT], [f32; CASCADE_COUNT], [f32; 4])>,
    ) {
        match shadow {
            Some((matrices, splits, params)) => {
                self.light_view_proj = matrices;
                self.cascade_splits = [0.0; 4];
                for (i, s) in splits.iter().enumerate() {
                    self.cascade_splits[i] = *s;
                }

                self.cascade_splits[3] = CASCADE_BLEND_FRACTION;
                self.shadow_params = [1.0, params[1], params[2], params[3]];
            }
            None => {
                self.light_view_proj = [Mat44::new_identity(); CASCADE_COUNT];
                self.cascade_splits = [0.0; 4];
                self.shadow_params = [0.0; 4];
            }
        }
    }

    /// Interpret xyz as fade start, fade end, and active region count.
    pub fn use_projected_shadow_regions(&mut self) {
        self.cascade_splits[3] = 0.0;
    }

    /// Pack linear fog as (1, start, end, 0), exponential fog as
    /// (2, density, exponent, 0), and no fog as zero.
    pub fn set_fog(&mut self, fog: Option<crate::scene::Fog>) {
        use crate::scene::FogFalloff;
        match fog {
            Some(crate::scene::Fog { color, falloff }) => {
                self.fog_color = [color[0], color[1], color[2], 0.0];
                self.fog_params = match falloff {
                    FogFalloff::Linear { start, end } => [1.0, start, end, 0.0],
                    FogFalloff::Exponential { density } => [2.0, density, 1.0, 0.0],
                    FogFalloff::ExponentialSquared { density } => [2.0, density, 2.0, 0.0],
                };
            }
            None => {
                self.fog_color = [0.0; 4];
                self.fog_params = [0.0; 4];
            }
        }
    }

    pub(super) fn set_secondary_fog(&mut self, fog: crate::scene::Fog) {
        let crate::scene::FogFalloff::Linear { start, end } = fog.falloff else {
            log::warn!("Secondary fog requires a linear falloff");
            return;
        };
        self.fog_color = [fog.color[0], fog.color[1], fog.color[2], 0.0];
        self.fog_params = [0.0, start, end, 1.0];
    }

    pub(super) fn set_reflection_fog(
        &mut self,
        general: Option<crate::scene::Fog>,
        secondary: Option<crate::scene::Fog>,
        use_secondary_world_fog: bool,
    ) {
        match secondary {
            Some(fog) if use_secondary_world_fog => self.set_fog(Some(fog)),
            Some(fog) => self.set_secondary_fog(fog),
            None => self.set_fog(general),
        }
    }

    /// Stamp the animation clock (elapsed seconds since engine start) into the
    /// per-frame UBO `time_params.x`. Time-driven vertex shaders (e.g. the
    /// PAL5 grass-wind shader) read this to phase their animation.
    pub fn set_time(&mut self, seconds: f32) {
        self.time_params[0] = seconds;
        self.set_water_time(seconds);
    }

    pub(super) fn set_water_time(&mut self, seconds: f32) {
        self.water_time[0] = seconds;
    }

    pub fn set_emissive_scale(&mut self, scale: f32) {
        self.time_params[1] = scale;
    }

    pub fn set_custom_fog(&mut self, params: [f32; 4], color: [f32; 4]) {
        self.custom_fog_params = params;
        self.custom_fog_color = color;
    }

    pub fn set_grass_lighting(&mut self, lighting: Option<([f32; 3], f32)>) {
        let ([r, g, b], shadow_ambient) = lighting.unwrap_or(([1.0; 3], 1.0));
        self.grass_color = [r, g, b, shadow_ambient];
    }
}

/// GPU-side layout of [`crate::rendering::MaterialParams`] used by the
/// per-material UBO (descriptor set 3). All members are `vec4`s for
/// std140 friendliness. Lane meanings:
///
/// - `tint`     — RGB tint and (premultiplied) alpha multiplier
/// - `misc.x`   — `alpha_ref` (consulted only when `ALPHA_TEST` is set)
/// - `misc.y`   — `intensity` (lightmap scalar; pass-through for non-
///                lightmap shaders that simply ignore it)
/// - `misc.z`   — `ambient_floor` (lightmap additive term)
/// - `misc.w`   — `fog_exempt` flag (`1.0` = skip scene fog for this material)
/// - `uv_xform` — primary-UV affine: xy = scale, zw = offset
/// - `ambient`  — reflectance / specular params (`Pal5RigidNormalLit` uses all 4 lanes)
/// - `emissive` — emissive color, or PAL5 `'M'`-tag ambient override when `w < 0`
/// - `shadow.x` — shadow-only alpha cutoff (zero = default)
/// - `uv_cross.xy` — off-diagonal primary-UV coefficients
#[repr(C)]
#[derive(Copy, Clone)]
pub struct MaterialParamsGpu {
    pub tint: [f32; 4],
    pub misc: [f32; 4],
    pub uv_xform: [f32; 4],
    pub ambient: [f32; 4],
    pub emissive: [f32; 4],
    pub light_positions: [[f32; 4]; 2],
    pub light_colors: [[f32; 4]; 2],
    pub light_ambient: [[f32; 4]; 2],
    pub light_attenuation: [[f32; 4]; 2],
    pub custom_diffuse: [f32; 4],
    pub custom_flags: [f32; 4],
    pub shadow: [f32; 4],
    pub uv_cross: [f32; 4],
}

impl MaterialParamsGpu {
    pub fn from_params(p: &crate::rendering::MaterialParams) -> Self {
        Self {
            tint: p.tint,
            misc: [
                p.alpha_ref,
                p.intensity,
                p.ambient_floor,
                if p.fog_exempt { 1.0 } else { 0.0 },
            ],
            uv_xform: [p.uv_scale[0], p.uv_scale[1], p.uv_offset[0], p.uv_offset[1]],
            ambient: p.ambient,
            emissive: p
                .ambient_override
                .map_or(p.emissive, |[r, g, b]| [r, g, b, -1.0]),
            light_positions: p.light_positions,
            light_colors: p.light_colors,
            light_ambient: p.light_ambient,
            light_attenuation: p.light_attenuation,
            custom_diffuse: p.custom_diffuse,
            custom_flags: [
                u32::from(p.uses_vertex_color) as f32,
                p.custom_opacity.unwrap_or(-1.),
                0.,
                0.,
            ],
            shadow: [p.shadow_alpha_ref, 0.0, 0.0, 0.0],
            uv_cross: [p.uv_cross[0], p.uv_cross[1], 0.0, 0.0],
        }
    }
}

#[cfg(test)]
mod spirv_abi_tests {
    use super::{MaterialParamsGpu, PerFrameUniformBuffer};
    use radiance_shader_build::spirv_reflect::inspect_uniform_blocks;
    use std::mem::offset_of;

    #[test]
    fn textured_vertex_shader_reads_off_diagonal_uv_coefficients() {
        let spv = include_bytes!(concat!(env!("OUT_DIR"), "/simple_triangle.vert.spv"));
        let blocks = inspect_uniform_blocks(spv).expect("valid SPIR-V");
        let material = blocks
            .iter()
            .find(|b| (b.set, b.binding) == (3, 0))
            .unwrap();
        assert_eq!(
            material.member("uv_cross").unwrap().offset as usize,
            offset_of!(MaterialParamsGpu, uv_cross)
        );
    }

    #[test]
    fn compiled_spirv_ubo_offsets_match_rust_repr_c_structs() {
        let spv = include_bytes!(concat!(env!("OUT_DIR"), "/actor_lit.frag.spv"));
        let blocks = inspect_uniform_blocks(spv).expect("valid SPIR-V");

        assert_eq!(offset_of!(PerFrameUniformBuffer, custom_params), 1024);

        let frame = blocks
            .iter()
            .find(|b| (b.set, b.binding) == (0, 0))
            .expect("PerFrameUbo at set=0, binding=0");
        assert_eq!(
            frame.member("view").unwrap().offset as usize,
            offset_of!(PerFrameUniformBuffer, view)
        );
        assert_eq!(
            frame.member("proj").unwrap().offset as usize,
            offset_of!(PerFrameUniformBuffer, projection)
        );
        assert_eq!(
            frame.member("ambient").unwrap().offset as usize,
            offset_of!(PerFrameUniformBuffer, ambient)
        );
        let light_pos = frame.member("lightPos").unwrap();
        assert_eq!(
            light_pos.offset as usize,
            offset_of!(PerFrameUniformBuffer, light_pos)
        );
        assert_eq!(light_pos.array_stride, Some(16));
        let light_color = frame.member("lightColor").unwrap();
        assert_eq!(
            light_color.offset as usize,
            offset_of!(PerFrameUniformBuffer, light_color)
        );
        assert_eq!(light_color.array_stride, Some(16));
        assert_eq!(
            frame.member("sunDir").unwrap().offset as usize,
            offset_of!(PerFrameUniformBuffer, sun_dir)
        );
        assert_eq!(
            frame.member("sunColor").unwrap().offset as usize,
            offset_of!(PerFrameUniformBuffer, sun_color)
        );
        let light_vp = frame.member("lightViewProj").unwrap();
        assert_eq!(
            light_vp.offset as usize,
            offset_of!(PerFrameUniformBuffer, light_view_proj)
        );
        assert_eq!(light_vp.array_stride, Some(64));
        assert_eq!(
            frame.member("cascadeSplits").unwrap().offset as usize,
            offset_of!(PerFrameUniformBuffer, cascade_splits)
        );
        assert_eq!(
            frame.member("shadowParams").unwrap().offset as usize,
            offset_of!(PerFrameUniformBuffer, shadow_params)
        );
        assert_eq!(
            frame.member("fogColor").unwrap().offset as usize,
            offset_of!(PerFrameUniformBuffer, fog_color)
        );
        assert_eq!(
            frame.member("fogParams").unwrap().offset as usize,
            offset_of!(PerFrameUniformBuffer, fog_params)
        );

        let material = blocks
            .iter()
            .find(|b| (b.set, b.binding) == (3, 0))
            .expect("MaterialParams at set=3, binding=0");
        assert_eq!(
            material.member("tint").unwrap().offset as usize,
            offset_of!(MaterialParamsGpu, tint)
        );
        assert_eq!(
            material.member("misc").unwrap().offset as usize,
            offset_of!(MaterialParamsGpu, misc)
        );
        assert_eq!(
            material.member("uv_xform").unwrap().offset as usize,
            offset_of!(MaterialParamsGpu, uv_xform)
        );
        assert_eq!(
            material.member("reflectance").unwrap().offset as usize,
            offset_of!(MaterialParamsGpu, ambient)
        );
    }
}
