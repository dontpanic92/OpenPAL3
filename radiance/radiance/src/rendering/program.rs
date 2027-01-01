use std::{
    hash::{Hash, Hasher},
    rc::Rc,
};

use super::VertexComponents;

/// Stable identity key for a shader program across `MaterialKey` and
/// per-device shader caches.
#[derive(Clone, Copy, Hash, PartialEq, Eq, Debug)]
pub struct ProgramKey(pub &'static str);

impl From<&'static ProgramDesc> for ProgramKey {
    fn from(desc: &'static ProgramDesc) -> Self {
        desc.key()
    }
}

impl PartialEq<ProgramDesc> for ProgramKey {
    fn eq(&self, other: &ProgramDesc) -> bool {
        self.0 == other.id
    }
}

impl PartialEq<&ProgramDesc> for ProgramKey {
    fn eq(&self, other: &&ProgramDesc) -> bool {
        self.0 == other.id
    }
}

/// Device-local monotonic handle assigned when a program is installed into a
/// backend shader cache. Used as a full-width (`u32`) draw-sort key.
#[derive(Clone, Copy, Hash, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct ProgramHandle(pub u32);

/// How a program's fragment output is weighted by alpha during
/// `AlphaBlend` / `Additive` pipeline creation.
#[derive(Clone, Copy, Hash, PartialEq, Eq, Debug, Default)]
pub enum BlendAlphaPolicy {
    /// Standard pipeline blend table.
    #[default]
    Standard,
    /// Straight-RGBA output: use `SRC_ALPHA` for both color and alpha source
    /// blend factors on `AlphaBlend` and `Additive`.
    StraightAlpha,
    /// Straight-RGBA on `AlphaBlend` (`SRC_ALPHA`), standard on `Additive`.
    StraightAlphaOnly,
    /// Straight-RGBA on `AlphaBlend` (`SRC_ALPHA`), `ONE` on `Additive`.
    StraightAlphaAdditiveOne,
    /// Standard on `AlphaBlend`, `ONE` on `Additive`.
    AdditiveOne,
}

/// Optional camera-alignment billboard mode applied during view culling.
#[derive(Clone, Copy, Hash, PartialEq, Eq, Debug, Default)]
pub enum BillboardMode {
    #[default]
    None,
    /// Replace the entity's world rotation with the camera's rotation while
    /// preserving its world translation.
    ViewAligned,
}

/// How a program participates in directional shadow-map rendering.
#[derive(Clone, Copy, Hash, PartialEq, Eq, Debug, Default)]
pub enum ShadowCasterPolicy {
    /// Standard opaque/cutout shadow caster.
    #[default]
    Standard,
    /// Cutout shadow caster that applies `material.uv_xform` to its UVs.
    CutoutTransformUv,
    /// Never casts shadows.
    None,
}

/// How runtime color overrides (`update_color`) interact with a program.
#[derive(Clone, Copy, Hash, PartialEq, Eq, Debug, Default)]
pub enum ColorOverridePolicy {
    /// Runtime color overrides are not supported.
    #[default]
    Unsupported,
    /// Replaces the material tint when authored alpha is opaque, leaving
    /// shader-specific parameters unchanged.
    MaterialTint,
    /// Supports color override on `Opaque | AlphaTest | AlphaBlend | Additive`
    /// when `params.tint[3] == 1.0`, setting `params.ambient[2] = 1.0` to flag
    /// tint multiplication in the fragment shader.
    PrelitTintFlag,
    /// Supports color override regardless of authored alpha, multiplying
    /// authored alpha by the override alpha, setting `params.ambient[2] = 1.0`,
    /// and culling draws when override alpha drops below 3/255.
    PrelitMultiplyAlpha,
}

/// Pass-routing role of a surface program inside the engine renderer.
#[derive(Clone, Copy, Hash, PartialEq, Eq, Debug, Default)]
pub enum SurfaceRole {
    #[default]
    Standard,
    /// Planar water surface (drives reflection/refraction passes and is skipped inside them).
    Water,
    /// Terrain surface (eligible for `TerrainOnly` reflection scope and terrain bucketing).
    Terrain,
    /// Wind-swayed grass card (applies grass-wind AABB inflation, cutout shadow wind, and fade).
    GrassWind,
    /// Alpha-blended skin surface deferred after the water refraction snapshot.
    DeferredSkin,
}

/// Vulkan-backend shader bytecode for a [`ProgramDesc`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VulkanProgramArtifacts {
    Spirv {
        vert: &'static [u8],
        frag: &'static [u8],
    },
    SpirvWithWeightedSkin {
        vert: &'static [u8],
        frag: &'static [u8],
        weighted_vert: &'static [u8],
    },
    Unsupported,
}

impl VulkanProgramArtifacts {
    pub(crate) fn has_weighted_skin(self) -> bool {
        matches!(self, Self::SpirvWithWeightedSkin { .. })
    }
}

/// VitaGL-backend shader source for a [`ProgramDesc`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VitaGlProgramArtifacts {
    Cg {
        vert: &'static [u8],
        frag: &'static [u8],
    },
    /// Fall back to VitaGL's built-in unlit textured shader while preserving
    /// the program's declared vertex stride/components.
    FallbackTextured,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FullscreenSource {
    StaticShader(&'static [u8]),
    OwnedShader(Rc<[u8]>),
    VitaCg {
        fragment: Rc<[u8]>,
        auxiliary: Option<(std::sync::Arc<image::RgbaImage>, super::SamplerDef)>,
    },
    History(FullscreenHistory),
}

impl FullscreenSource {
    pub fn shader_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::StaticShader(bytes) => Some(bytes),
            Self::OwnedShader(bytes) => Some(bytes),
            Self::VitaCg { .. } | Self::History(_) => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct FullscreenHistory {
    pub(crate) playback: Rc<()>,
    pub delta_sec: f32,
}

impl PartialEq for FullscreenHistory {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.playback, &other.playback)
            && self.delta_sec.to_bits() == other.delta_sec.to_bits()
    }
}

impl Eq for FullscreenHistory {}

/// Generic fullscreen post-process fragment pass executed over `SceneColor`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomFullscreenEffect {
    /// Stable cache key for the compiled fullscreen pipeline.
    pub id: &'static str,
    /// A Vulkan or VitaGL fragment program, or a backend-native frame-history composite.
    pub source: FullscreenSource,
    /// Up to 16 bytes of push constants forwarded to the fragment stage.
    pub push_constants: [u32; 4],
    /// Exact byte size of the shader's push-constant block (0..=16).
    pub push_constant_bytes: u8,
    /// Draw the supplied frame UI into scene color before sampling it.
    /// Leave false for effects that should run underneath UI.
    pub capture_ui: bool,
}

impl CustomFullscreenEffect {
    pub fn frame_history() -> Self {
        Self {
            id: "radiance.fullscreen.history",
            source: FullscreenSource::History(FullscreenHistory {
                playback: Rc::new(()),
                delta_sec: 0.,
            }),
            push_constants: [0; 4],
            push_constant_bytes: 0,
            capture_ui: true,
        }
    }

    pub fn history(&self) -> Option<&FullscreenHistory> {
        match &self.source {
            FullscreenSource::History(history) => Some(history),
            _ => None,
        }
    }
}

/// Self-describing static shader program descriptor.
///
/// Game crates define `pub static MY_PROGRAM: ProgramDesc = ProgramDesc { ... };`
/// and pass `&MY_PROGRAM` to [`super::MaterialDef::builder`] and
/// [`super::ComponentFactory::supports_program`]. The engine never needs to know
/// about game-specific programs at compile time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgramDesc {
    /// Stable unique identifier (e.g. `"openpal4.effect"`).
    pub id: &'static str,
    /// Expected vertex buffer layout.
    pub vertex_components: VertexComponents,
    /// Alpha blending policy for `AlphaBlend` / `Additive`.
    pub blend_alpha: BlendAlphaPolicy,
    /// When true, `BlendMode::AlphaTest` keeps color blending disabled.
    pub alpha_test_disables_blend: bool,
    /// Optional view-aligned billboard transform override during culling.
    pub billboard: BillboardMode,
    /// Whether runtime actor alpha/tint overrides (`set_alpha_override` /
    /// `set_tint_override`) are supported.
    pub supports_actor_alpha_tint: bool,
    /// Whether this program consumes per-instance local lights selected via
    /// [`super::ScenePreparer::select_instance_lights`].
    pub uses_instance_lights: bool,
    /// Shadow-map depth pass policy.
    pub shadow_caster: ShadowCasterPolicy,
    /// Runtime color-override policy.
    pub color_override: ColorOverridePolicy,
    /// Pass-routing role inside the engine renderer.
    pub surface_role: SurfaceRole,
    /// Optional custom Vulkan specialization constants (`(constant_id, value)`).
    pub custom_spec_constants: &'static [(u32, u32)],
    /// Vulkan SPIR-V vertex/fragment binaries.
    pub vulkan: VulkanProgramArtifacts,
    /// VitaGL Cg vertex/fragment sources.
    pub vitagl: VitaGlProgramArtifacts,
}

impl ProgramDesc {
    pub const fn key(&self) -> ProgramKey {
        ProgramKey(self.id)
    }
}

/// Program specification carried by [`super::MaterialDef`] and backend
/// materials, wrapping a static [`ProgramDesc`].
#[derive(Clone, Copy, Debug)]
pub struct ProgramSpec(pub &'static ProgramDesc);

impl ProgramSpec {
    pub const fn desc(&self) -> &'static ProgramDesc {
        self.0
    }

    pub const fn key(&self) -> ProgramKey {
        self.0.key()
    }

    pub const fn blend_alpha_policy(&self) -> BlendAlphaPolicy {
        self.0.blend_alpha
    }

    pub const fn surface_role(&self) -> SurfaceRole {
        self.0.surface_role
    }

    pub const fn color_override_policy(&self) -> ColorOverridePolicy {
        self.0.color_override
    }

    pub const fn shadow_caster_policy(&self) -> ShadowCasterPolicy {
        self.0.shadow_caster
    }

    pub const fn custom_spec_constants(&self) -> &'static [(u32, u32)] {
        self.0.custom_spec_constants
    }

    pub const fn custom_spec_constant(&self, id: u32) -> u32 {
        let mut i = 0;
        while i < self.0.custom_spec_constants.len() {
            if self.0.custom_spec_constants[i].0 == id {
                return self.0.custom_spec_constants[i].1;
            }
            i += 1;
        }
        0
    }

    pub const fn alpha_test_disables_blend(&self) -> bool {
        self.0.alpha_test_disables_blend
    }

    pub const fn billboard_mode(&self) -> BillboardMode {
        self.0.billboard
    }

    pub const fn supports_actor_alpha_tint(&self) -> bool {
        self.0.supports_actor_alpha_tint
    }

    pub const fn uses_instance_lights(&self) -> bool {
        self.0.uses_instance_lights
    }
}

impl PartialEq for ProgramSpec {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl PartialEq<&ProgramDesc> for ProgramSpec {
    fn eq(&self, other: &&ProgramDesc) -> bool {
        self.0.id == other.id
    }
}

impl Eq for ProgramSpec {}

impl Hash for ProgramSpec {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key().hash(state);
    }
}

impl From<&'static ProgramDesc> for ProgramSpec {
    fn from(desc: &'static ProgramDesc) -> Self {
        Self(desc)
    }
}
