use super::VertexComponents;

pub trait Shader {
    fn name(&self) -> &str;
}

#[derive(Copy, Clone, Hash, PartialEq, Eq, Debug)]
pub enum ShaderProgram {
    TexturedNoLight,
    /// PAL3A's straight-alpha blob with optional native depth fog.
    #[cfg(vulkan)]
    Pal3aShadow,
    /// Camera-aligned PAL3 scene flames and glows with straight-alpha additive blending.
    #[cfg(vulkan)]
    Pal3SceneSprite,
    TexturedLightmap,
    /// Lit secondary UV texture, alpha-masked by the animated primary UV texture.
    #[cfg(not(vita))]
    TexturedDualUv,
    /// Per-vertex Y-gradient. Used by the PAL4 nav-mesh floor/wall
    /// debug visualization: the fragment color is `mix(low, high, t)`
    /// where `t = (worldY - y_min) / (y_max - y_min)`. Parameters are
    /// carried through the shared `MaterialParams` UBO via field-reuse
    /// (see `GradientYMaterialDef`). Texture binding is a single 1×1
    /// white dummy so the existing per-material descriptor-set plumbing
    /// (which expects ≥ 1 texture) keeps working unchanged.
    GradientY,

    /// Dynamically-lit textured shader: per-pixel Lambert diffuse summed
    /// over the scene's omni point lights plus a flat ambient term. Used
    /// by PAL3 actors (MV3 meshes carry per-frame vertex normals). Reads
    /// the lighting environment from the per-frame UBO (set 0); requires
    /// the `NORMAL` vertex component.
    TexturedDynamicLit,
    /// RenderWare static gloss with vertex lighting and optional directional shadows.
    #[cfg(not(vita))]
    StaticVertexGloss,
    /// PAL5's plain gameplay skin: vertex Lambert and local lights, without gloss.
    #[cfg(not(vita))]
    Pal5SkinLit,
    /// Regular RenderWare lighting with baked vertex emissive color.
    #[cfg(not(vita))]
    Pal5PrelitLit,

    /// PAL5 normal-mapped actor/prop shader. The diffuse texture is paired
    /// with the `<name>_N.dds` tangent-space normal map that PAL5's DFF
    /// material convention supplies outside the RW texture fields. It uses
    /// tangent stream generated from bind-pose position/UV triangles.
    Pal5NormalLit,
    /// PAL5 gameplay normal-mapped skin, with vertex local lighting.
    #[cfg(not(vita))]
    Pal5SkinNormalLit,
    /// PAL5 title's unshadowed per-vertex gloss / skinned Lambert lighting.
    #[cfg(not(vita))]
    Pal5TitleLit,
    /// PAL5 title's light-aligned normal-map basis and unscaled directional sun.
    #[cfg(not(vita))]
    Pal5TitleNormalLit,

    /// PAL5 animated water plane shader (`Shader/waterX2.vsh` / `waterX2.psh`),
    /// sampling `Shader/wavesbump.tga` across four scrolling world-XZ octaves.
    Pal5Water,

    /// PAL3 actor (skin) shader. Faithful reproduction of the original PAL3
    /// `gfxscript/skin_lit*.cg` model: at most the two nearest omni point
    /// lights, a hard N·L clamp at 0, ambient added flat, texture-modulated.
    /// Requires `POSITION | NORMAL | TEXCOORD`. Distinct from
    /// `TexturedDynamicLit` (which sums all lights with a wrap floor; used by
    /// PAL5). Lives under `shaders/openpal3/`.
    Pal3Actor,

    /// PAL3 static geometry shader (POL/CVD). Same single-texture Lambert
    /// model as `Pal3Actor` (`gfxscript/geom_1L/2L`) but for non-skinned
    /// scenery; lightmapped POL surfaces use `TexturedLightmap` instead.
    /// Requires `POSITION | NORMAL | TEXCOORD`. Lives under `shaders/openpal3/`.
    Pal3Geom,

    /// PAL3 baked POL geometry with native texture-stage modulation and coverage.
    #[cfg(vulkan)]
    Pal3Lightmap,

    /// PAL3 static prop shader (CVD items) — ambient-only (`gfxscript/geom.gbf`
    /// no-light pass): texture × scene ambient, no per-vertex directional term.
    /// Keeps CVD props evenly dim instead of split bright/dark. Requires
    /// `POSITION | NORMAL | TEXCOORD`. Lives under `shaders/openpal3/`.
    Pal3Prop,

    /// Native PAL3 quad stream: XYZ, packed ARGB, UV; straight texture*diffuse.
    /// The instance matrix is the complete native local-to-D3D-clip transform,
    /// not a world matrix. No camera view or depth remap is applied again.
    #[cfg(not(vita))]
    Pal3Quad,

    /// Camera-space PAL3 particle triangles, with independent native blend
    /// factors and an optional strict GREATER alpha comparison.
    #[cfg(not(vita))]
    Pal3Particle,

    /// World-space PAL4 prelit effects with straight texture/vertex RGBA.
    #[cfg(not(vita))]
    Pal4Effect,

    /// PAL5 terrain multi-layer splat shader. Blends up to four terrain
    /// textures (`texSampler[0..4]`) per-texel by a weight atlas
    /// (`texSampler[4]`, RGBA = the four layers' weights), then applies the
    /// same dynamic Lambert lighting as `TexturedDynamicLit`. Requires
    /// `POSITION | NORMAL | TEXCOORD` (the texcoord carries the per-block
    /// weight-atlas UV; terrain-texture tiling UV is derived from world
    /// position). `MaterialParams.misc.x` carries the active layer count.
    TerrainSplat,

    /// PAL5 grass-wind shader. A single alpha-test textured billboard (like
    /// [`ShaderProgram::TexturedNoLight`]) whose vertex stage sways blade tips
    /// over time for a wind effect. Requires `POSITION | TEXCOORD`; reads the
    /// per-frame `time` uniform and carries wind strength/speed in
    /// `MaterialParams.uv_xform.xy`. The grass billboard texture (real
    /// `cao###` color masked by a blade alpha) is baked CPU-side.
    GrassWind,
}

pub(crate) struct ShaderProgramData {
    pub(crate) name: &'static str,
    pub(crate) vert_src: &'static [u8],
    pub(crate) frag_src: &'static [u8],
    pub(crate) components: VertexComponents,
}

impl ShaderProgramData {
    pub(crate) fn new(
        name: &'static str,
        vert_src: &'static [u8],
        frag_src: &'static [u8],
        components: VertexComponents,
    ) -> Self {
        Self {
            name,
            vert_src,
            frag_src,
            components,
        }
    }
}
