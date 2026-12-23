use std::hash::{Hash, Hasher};

use super::{ShaderProgram, VertexComponents};

/// Stable identity key for a shader program across `MaterialKey` and
/// per-device shader caches.
///
/// Built-in engine programs carry [`ProgramKey::Builtin`]; external/game
/// programs carry [`ProgramKey::Custom`] with their static descriptor ID.
#[derive(Clone, Copy, Hash, PartialEq, Eq, Debug)]
pub enum ProgramKey {
    Builtin(ShaderProgram),
    Custom(&'static str),
}

impl From<ShaderProgram> for ProgramKey {
    fn from(program: ShaderProgram) -> Self {
        Self::Builtin(program)
    }
}

impl From<&'static ProgramDesc> for ProgramKey {
    fn from(desc: &'static ProgramDesc) -> Self {
        desc.key()
    }
}

impl PartialEq<ShaderProgram> for ProgramKey {
    fn eq(&self, other: &ShaderProgram) -> bool {
        matches!(self, ProgramKey::Builtin(p) if p == other)
    }
}

impl PartialEq<ProgramKey> for ShaderProgram {
    fn eq(&self, other: &ProgramKey) -> bool {
        other == self
    }
}

impl PartialEq<ProgramDesc> for ProgramKey {
    fn eq(&self, other: &ProgramDesc) -> bool {
        matches!(self, ProgramKey::Custom(id) if *id == other.id)
    }
}

impl PartialEq<&ProgramDesc> for ProgramKey {
    fn eq(&self, other: &&ProgramDesc) -> bool {
        *self == **other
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
    /// Supports color override on `Opaque | AlphaTest | AlphaBlend | Additive`
    /// when `params.tint[3] == 1.0`, setting `params.ambient[2] = 1.0` to flag
    /// tint multiplication in the fragment shader.
    PrelitTintFlag,
}

/// Vulkan-backend shader bytecode for a [`ProgramDesc`].
#[derive(Clone, Copy, Debug)]
pub enum VulkanProgramArtifacts {
    Spirv {
        vert: &'static [u8],
        frag: &'static [u8],
    },
    Unsupported,
}

/// VitaGL-backend shader source for a [`ProgramDesc`].
#[derive(Clone, Copy, Debug)]
pub enum VitaGlProgramArtifacts {
    Cg {
        vert: &'static [u8],
        frag: &'static [u8],
    },
    Unsupported,
}

/// Self-describing static shader program descriptor.
///
/// Game crates define `pub static MY_PROGRAM: ProgramDesc = ProgramDesc { ... };`
/// and pass `&MY_PROGRAM` to [`super::MaterialDef::builder`] and
/// [`super::ComponentFactory::supports_program`]. The engine never needs to know
/// about game-specific programs at compile time.
#[derive(Clone, Copy, Debug)]
pub struct ProgramDesc {
    /// Stable unique identifier (e.g. `"openpal4.effect"`).
    pub id: &'static str,
    /// Expected vertex buffer layout.
    pub vertex_components: VertexComponents,
    /// Alpha blending policy for `AlphaBlend` / `Additive`.
    pub blend_alpha: BlendAlphaPolicy,
    /// Shadow-map depth pass policy.
    pub shadow_caster: ShadowCasterPolicy,
    /// Runtime color-override policy.
    pub color_override: ColorOverridePolicy,
    /// Vulkan SPIR-V vertex/fragment binaries.
    pub vulkan: VulkanProgramArtifacts,
    /// VitaGL Cg vertex/fragment sources.
    pub vitagl: VitaGlProgramArtifacts,
}

impl ProgramDesc {
    pub const fn key(&self) -> ProgramKey {
        ProgramKey::Custom(self.id)
    }
}

/// Program specification carried by [`super::MaterialDef`] and backend
/// materials. Accepts either a built-in [`ShaderProgram`] or a static
/// [`ProgramDesc`].
#[derive(Clone, Copy, Debug)]
pub enum ProgramSpec {
    Builtin(ShaderProgram),
    Custom(&'static ProgramDesc),
}

impl ProgramSpec {
    pub const fn key(&self) -> ProgramKey {
        match self {
            ProgramSpec::Builtin(p) => ProgramKey::Builtin(*p),
            ProgramSpec::Custom(desc) => desc.key(),
        }
    }

    pub const fn builtin(&self) -> Option<ShaderProgram> {
        match self {
            ProgramSpec::Builtin(p) => Some(*p),
            ProgramSpec::Custom(_) => None,
        }
    }

    pub const fn custom(&self) -> Option<&'static ProgramDesc> {
        match self {
            ProgramSpec::Builtin(_) => None,
            ProgramSpec::Custom(desc) => Some(desc),
        }
    }
}

impl PartialEq for ProgramSpec {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for ProgramSpec {}

impl Hash for ProgramSpec {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key().hash(state);
    }
}

impl From<ShaderProgram> for ProgramSpec {
    fn from(program: ShaderProgram) -> Self {
        Self::Builtin(program)
    }
}

impl From<&'static ProgramDesc> for ProgramSpec {
    fn from(desc: &'static ProgramDesc) -> Self {
        Self::Custom(desc)
    }
}
