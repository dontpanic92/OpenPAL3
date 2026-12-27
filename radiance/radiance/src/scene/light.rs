use crate::math::{Mat44, Vec3};

pub fn sun_billboard_frame(center: Vec3, eye: Vec3, scale: f32) -> Option<Mat44> {
    let mut at = Vec3::sub(&center, &eye);
    if at.norm2() <= f32::EPSILON {
        return None;
    }
    at.normalize();
    let mut right = Vec3::cross(&Vec3::UP, &at);
    if right.norm2() < 1e-6 {
        right = Vec3::new(1.0, 0.0, 0.0);
    } else {
        right.normalize();
    }
    // Retail's sun frame uses right × at, so local Y points down.
    let up = Vec3::cross(&right, &at);
    let mut matrix = Mat44::new_identity();
    for (i, v) in [right, up, at, center].into_iter().enumerate() {
        let scale = if i == 3 { 1.0 } else { scale };
        matrix[0][i] = v.x * scale;
        matrix[1][i] = v.y * scale;
        matrix[2][i] = v.z * scale;
    }
    Some(matrix)
}

/// A scene light with world-space position, linear RGB and legacy range-based
/// falloff. Native PAL3 shading uses the separate [`SceneLight::shading`]
/// parameters: its disk ranges are spatial bounds, not attenuation curves.
#[derive(Debug, Clone, Copy)]
pub struct SceneLight {
    pub position: Vec3,
    pub color: [f32; 3],
    /// `[inner, outer]` attenuation radii. Within `inner` the light is at full
    /// intensity; it falls linearly to zero at `outer`. A non-finite or very
    /// large value (>= [`SceneLight::NO_ATTENUATION`]) means "no attenuation".
    pub range: [f32; 2],
    /// Native PAL3 shading parameters, independent of range-based falloff.
    pub shading: Option<SceneLightShading>,
}

#[derive(Debug, Clone, Copy)]
pub struct SceneLightShading {
    pub position: Vec3,
    pub diffuse: [f32; 3],
    pub ambient: [f32; 3],
    /// Authored specular RGB, when supplied separately from ambient.
    pub specular: Option<[f32; 3]>,
    /// Constant, linear and quadratic denominator coefficients.
    pub attenuation: [f32; 3],
    /// Whether this light is eligible to illuminate baked/lightmapped geometry.
    pub affects_baked: bool,
}

impl SceneLight {
    /// Range values at or above this are treated as un-attenuated by legacy
    /// shaders. This includes PAL3's sqrt(FLT_MAX) spatial bounds (~1.8e19).
    pub const NO_ATTENUATION: f32 = 1.0e18;

    pub fn new(position: Vec3, color: [f32; 3]) -> Self {
        Self::with_range(position, color, [f32::MAX, f32::MAX])
    }

    pub fn with_range(position: Vec3, color: [f32; 3], range: [f32; 2]) -> Self {
        Self {
            position,
            color,
            range,
            shading: None,
        }
    }
}

/// A single directional ("sun") light. Unlike [`SceneLight`], a directional
/// light has no position and no attenuation: every lit fragment receives the
/// same parallel light from `direction`. PAL5 maps ship exactly one such sun
/// per scene (`envinfo.env`), modeled here as a first-class light type rather
/// than a far-away point light.
#[derive(Debug, Clone, Copy)]
pub struct DirectionalLight {
    /// Unit direction **from the surface toward the light** (i.e. the
    /// direction the sun's rays come *from*), in world space.
    pub direction: Vec3,
    /// Linear RGB color / intensity of the sun.
    pub color: [f32; 3],
}

/// Overlapping directional shadow regions fitted from the full-frame camera
/// optics and selected by light-space XY coverage rather than eye depth.
#[derive(Debug, Clone, Copy)]
pub struct ProjectedSunShadows {
    /// Camera depths used to fit each region; zero marks an unused final slot.
    pub fit_depths: [f32; 3],
    pub tile_size: u32,
}

impl DirectionalLight {
    pub fn new(direction: Vec3, color: [f32; 3]) -> Self {
        Self { direction, color }
    }
}

/// Linear distance fog applied to opaque/cutout world geometry. Modeled on
/// classic D3D9 linear eye-space fog: a fragment at view-space depth `d`
/// (positive, forward) is blended toward [`Fog::color`] by
/// `1 - saturate((end - d) / (end - start))`, so geometry at or beyond `end`
/// is fully fogged and geometry at or before `start` is unfogged.
///
/// PAL5 ships exactly this per map in `envinfo.env` (its original engine sets
/// `D3DRS_FOGSTART`/`FOGEND` from `[0,1]` fractions of its `far = 1000`
/// projection). `start`/`end` here are **absolute view-space distances** in
/// world units — callers do the fraction → distance scaling.
#[derive(Debug, Clone, Copy)]
pub struct Fog {
    /// Linear RGB fog color, blended in with distance.
    pub color: [f32; 3],
    pub falloff: FogFalloff,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FogFalloff {
    Linear { start: f32, end: f32 },
    Exponential { density: f32 },
    ExponentialSquared { density: f32 },
}

impl Fog {
    pub fn new(color: [f32; 3], start: f32, end: f32) -> Self {
        Self {
            color,
            falloff: FogFalloff::Linear { start, end },
        }
    }
}

/// Per-scene post-process bloom ("Glow"), modeled on PAL5's `glow.psh`
/// pipeline: bright-pass `max(color - threshold, 0) / (1 - threshold)` into a
/// 512×512 target, `blur_iterations` symmetric ping-pong bilinear 2×2 box-blur
/// pairs (+0.5 / -0.5 texel), then additive composite weighted by `strength`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bloom {
    /// Bright-pass threshold subtracted per channel (`c0` in `glow.psh`).
    pub threshold: [f32; 3],
    /// Additive composite weight (`D3DRS_BLENDFACTOR` in PAL5).
    pub strength: [f32; 3],
    /// Number of symmetric ping-pong blur iterations (each = 2 passes).
    pub blur_iterations: u32,
}

impl Bloom {
    pub fn new(threshold: [f32; 3], strength: [f32; 3], blur_iterations: u32) -> Self {
        Self {
            threshold,
            strength,
            blur_iterations,
        }
    }
}

/// Which world buckets a planar water reflection pass renders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WaterReflectionScope {
    /// Sky only.
    SkyOnly,
    /// Sky and terrain only.
    TerrainOnly,
    /// Full world: sky, terrain, props, effects, characters, and sun.
    #[default]
    Full,
}

/// Per-scene lighting environment consumed by the renderer when shading
/// dynamically-lit objects.
#[derive(Debug, Clone, Default)]
pub struct SceneLighting {
    /// Flat ambient term added to every lit fragment.
    pub ambient: [f32; 3],
    /// Active point lights.
    pub lights: Vec<SceneLight>,
    /// Scale of authored emissive RGB for shaders that consume `timeParams.y`.
    pub emissive_scale: f32,
    /// Optional directional sun light. When present, lit shaders add a
    /// Lambert term for it with no attenuation, on top of ambient and the
    /// point lights.
    pub sun: Option<DirectionalLight>,
    /// Whether the renderer should build cascaded shadow maps for `sun`.
    pub sun_casts_shadows: bool,
    /// Optional direction toward the sun for shadow fitting and culling only.
    pub sun_shadow_direction: Option<Vec3>,
    pub projected_sun_shadows: Option<ProjectedSunShadows>,
    /// Optional distance fog. When present, world geometry shaders
    /// blend their result toward [`Fog::color`] with view-space depth. `None`
    /// disables this general fog path.
    pub fog: Option<Fog>,
    /// Optional secondary linear fog forwarded in the secondary fog UBO slots.
    pub secondary_fog: Option<Fog>,
    /// Custom per-frame fog parameter vector forwarded to custom game shaders.
    pub custom_fog_params: [f32; 4],
    /// Custom per-frame fog color vector forwarded to custom game shaders.
    pub custom_fog_color: [f32; 4],
    /// Optional post-process bloom applied to the 3D scene before UI/ImGui.
    pub bloom: Option<Bloom>,
    /// World position of the scatter source and its additive exposure.
    pub light_scatter: Option<(Vec3, f32)>,
    /// Authored world position for a fixed sun billboard that does not follow the eye.
    pub fixed_sun_position: Option<Vec3>,
    /// Far-plane multiplier for planar water reflections.
    pub water_reflection_far_scale: f32,
    /// World buckets rendered into the planar water reflection pass.
    pub water_reflection_scope: WaterReflectionScope,
    /// Scene-wide grass tint; absent means the atlas colors are unmodified.
    pub grass_color: Option<[f32; 3]>,
    /// Fraction of grass color retained in full shadow, defaulting to one.
    pub grass_shadow_ambient: Option<f32>,
    /// Opaque per-frame extension `vec4` slots forwarded verbatim to custom
    /// shaders starting at UBO byte offset 1024.
    pub custom_frame_params: [[f32; 4]; 5],
}

impl SceneLighting {
    pub fn new(ambient: [f32; 3], lights: Vec<SceneLight>) -> Self {
        Self {
            ambient,
            lights,
            emissive_scale: 0.0,
            sun: None,
            sun_casts_shadows: true,
            sun_shadow_direction: None,
            projected_sun_shadows: None,
            fog: None,
            secondary_fog: None,
            custom_fog_params: [0.0; 4],
            custom_fog_color: [0.0; 4],
            bloom: None,
            light_scatter: None,
            fixed_sun_position: None,
            water_reflection_far_scale: 1.0,
            water_reflection_scope: WaterReflectionScope::Full,
            grass_color: None,
            grass_shadow_ambient: None,
            custom_frame_params: [[0.0; 4]; 5],
        }
    }

    /// Build a lighting environment with a directional sun in addition to the
    /// ambient term and any point lights.
    pub fn with_sun(ambient: [f32; 3], lights: Vec<SceneLight>, sun: DirectionalLight) -> Self {
        Self {
            ambient,
            lights,
            emissive_scale: 0.0,
            sun: Some(sun),
            sun_casts_shadows: true,
            sun_shadow_direction: None,
            projected_sun_shadows: None,
            fog: None,
            secondary_fog: None,
            custom_fog_params: [0.0; 4],
            custom_fog_color: [0.0; 4],
            bloom: None,
            light_scatter: None,
            fixed_sun_position: None,
            water_reflection_far_scale: 1.0,
            water_reflection_scope: WaterReflectionScope::Full,
            grass_color: None,
            grass_shadow_ambient: None,
            custom_frame_params: [[0.0; 4]; 5],
        }
    }

    /// Attach linear distance fog to this lighting environment (builder-style).
    pub fn with_fog(mut self, fog: Fog) -> Self {
        self.fog = Some(fog);
        self
    }

    pub fn with_bloom(mut self, bloom: Bloom) -> Self {
        self.bloom = Some(bloom);
        self
    }

    pub fn with_sun_shadows(mut self, enabled: bool) -> Self {
        self.sun_casts_shadows = enabled;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sun_shadowing_defaults_on_and_can_be_disabled() {
        let sun = DirectionalLight::new(Vec3::new(0.0, 1.0, 0.0), [1.0; 3]);
        assert!(SceneLighting::with_sun([0.0; 3], vec![], sun).sun_casts_shadows);
        assert!(
            !SceneLighting::with_sun([0.0; 3], vec![], sun)
                .with_sun_shadows(false)
                .sun_casts_shadows
        );
    }
}
