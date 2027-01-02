//! Game-owned shader program descriptors compiled into `yaobow/shared` and
//! passed to `radiance` via [`radiance::rendering::ProgramDesc`].

#[cfg(any(
    feature = "renderware",
    feature = "pal3-runtime",
    feature = "pal5-runtime"
))]
use radiance::rendering::{
    BillboardMode, BlendAlphaPolicy, ColorOverridePolicy, ProgramDesc, ShadowCasterPolicy,
    SurfaceRole, VertexComponents, VitaGlProgramArtifacts, VulkanProgramArtifacts,
};

#[cfg(all(feature = "renderware", vulkan))]
static PAL4_EFFECT_VERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal4_effect.vert.spv"));
#[cfg(all(feature = "renderware", vulkan))]
static PAL4_EFFECT_FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal4_effect.frag.spv"));

/// World-space PAL4/RenderWare prelit effects with straight texture/vertex RGBA.
#[cfg(feature = "renderware")]
pub static PAL4_EFFECT_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal4.effect",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::DIFFUSE_ARGB)
        .union(VertexComponents::TEXCOORD),
    blend_alpha: BlendAlphaPolicy::StraightAlpha,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::CutoutTransformUv,
    color_override: ColorOverridePolicy::PrelitTintFlag,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[],
    #[cfg(vulkan)]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL4_EFFECT_VERT,
        frag: PAL4_EFFECT_FRAG,
    },
    #[cfg(not(vulkan))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    #[cfg(vita)]
    vitagl: VitaGlProgramArtifacts::Cg {
        vert: include_bytes!("../shaders/openpal4/pal4_effect.vita.vert"),
        frag: concat!(
            include_str!("../shaders/openpal4/fog.vita.cg"),
            include_str!("../shaders/openpal4/pal4_effect.vita.frag"),
        )
        .as_bytes(),
    },
    #[cfg(not(vita))]
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

#[cfg(feature = "pal4")]
pub static PAL4_PROP_AMBIENT_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal4.prop_ambient",
    color_override: ColorOverridePolicy::MaterialTint,
    custom_spec_constants: &[(2, 1)],
    #[cfg(vita)]
    blend_alpha: BlendAlphaPolicy::StraightAlpha,
    #[cfg(vita)]
    vitagl: VitaGlProgramArtifacts::Cg {
        vert: include_bytes!("../shaders/openpal4/pal4_prop_ambient.vita.vert"),
        frag: concat!(
            include_str!("../shaders/openpal4/fog.vita.cg"),
            include_str!("../shaders/openpal4/pal4_effect.vita.frag"),
        )
        .as_bytes(),
    },
    ..radiance::rendering::TEXTURED_NO_LIGHT_PROGRAM
};

#[cfg(feature = "pal4")]
pub static PAL4_PROP_PRELIT_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal4.prop_prelit",
    color_override: ColorOverridePolicy::MaterialTint,
    #[cfg(vulkan)]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: include_bytes!(concat!(env!("OUT_DIR"), "/pal4_prop_prelit.vert.spv")),
        frag: PAL4_EFFECT_FRAG,
    },
    #[cfg(vita)]
    vitagl: VitaGlProgramArtifacts::Cg {
        vert: include_bytes!("../shaders/openpal4/pal4_prop_prelit.vita.vert"),
        frag: concat!(
            include_str!("../shaders/openpal4/fog.vita.cg"),
            include_str!("../shaders/openpal4/pal4_effect.vita.frag"),
        )
        .as_bytes(),
    },
    ..PAL4_EFFECT_PROGRAM
};

#[cfg(feature = "pal4")]
pub static PAL4_ACTOR_LIT_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal4.actor_lit",
    color_override: ColorOverridePolicy::PrelitTintFlag,
    ..PAL4_PROP_PRELIT_PROGRAM
};

#[cfg(feature = "pal4")]
pub static PAL4_ENVIRONMENT_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal4.environment",
    vertex_components: PAL4_EFFECT_PROGRAM
        .vertex_components
        .union(VertexComponents::NORMAL),
    #[cfg(vulkan)]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: include_bytes!(concat!(env!("OUT_DIR"), "/pal4_environment.vert.spv")),
        frag: include_bytes!(concat!(env!("OUT_DIR"), "/pal4_environment.frag.spv")),
    },
    #[cfg(vita)]
    vitagl: VitaGlProgramArtifacts::Cg {
        vert: include_bytes!("../shaders/openpal4/pal4_environment.vita.vert"),
        frag: concat!(
            include_str!("../shaders/openpal4/fog.vita.cg"),
            include_str!("../shaders/openpal4/pal4_environment.vita.frag"),
        )
        .as_bytes(),
    },
    ..PAL4_PROP_PRELIT_PROGRAM
};

#[cfg(feature = "renderware")]
pub static PAL4_LIGHTMAP_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal4.lightmap",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::DIFFUSE_ARGB)
        .union(VertexComponents::TEXCOORD)
        .union(VertexComponents::TEXCOORD2),
    blend_alpha: BlendAlphaPolicy::StraightAlpha,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::CutoutTransformUv,
    color_override: ColorOverridePolicy::Unsupported,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[],
    #[cfg(vulkan)]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: include_bytes!(concat!(env!("OUT_DIR"), "/pal4_lightmap.vert.spv")),
        frag: include_bytes!(concat!(env!("OUT_DIR"), "/pal4_lightmap.frag.spv")),
    },
    #[cfg(not(vulkan))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    #[cfg(vita)]
    vitagl: VitaGlProgramArtifacts::Cg {
        vert: include_bytes!("../shaders/openpal4/pal4_lightmap.vita.vert"),
        frag: concat!(
            include_str!("../shaders/openpal4/fog.vita.cg"),
            include_str!("../shaders/openpal4/pal4_lightmap.vita.frag"),
        )
        .as_bytes(),
    },
    #[cfg(not(vita))]
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

#[cfg(all(feature = "pal4", vulkan))]
pub(crate) static PAL4_PROJECTED_DIFFUSE_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal4.projected_diffuse",
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL4_EFFECT_VERT,
        frag: include_bytes!(concat!(env!("OUT_DIR"), "/pal4_projected_diffuse.frag.spv")),
    },
    ..PAL4_EFFECT_PROGRAM
};

#[cfg(all(feature = "pal4", vulkan))]
pub(crate) static PAL4_PROJECTED_LIGHTMAP_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal4.projected_lightmap",
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: include_bytes!(concat!(env!("OUT_DIR"), "/pal4_lightmap.vert.spv")),
        frag: include_bytes!(concat!(
            env!("OUT_DIR"),
            "/pal4_projected_lightmap.frag.spv"
        )),
    },
    ..PAL4_LIGHTMAP_PROGRAM
};

#[cfg(feature = "renderware")]
pub static PAL4_BUMP_REFLECTION_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal4.bump_reflection",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::NORMAL)
        .union(VertexComponents::TEXCOORD)
        .union(VertexComponents::TANGENT),
    blend_alpha: BlendAlphaPolicy::StraightAlpha,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::CutoutTransformUv,
    color_override: ColorOverridePolicy::MaterialTint,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[],
    #[cfg(vulkan)]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: include_bytes!(concat!(env!("OUT_DIR"), "/pal4_bump_reflection.vert.spv")),
        frag: include_bytes!(concat!(env!("OUT_DIR"), "/pal4_bump_reflection.frag.spv")),
    },
    #[cfg(not(vulkan))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    #[cfg(vita)]
    vitagl: VitaGlProgramArtifacts::Cg {
        vert: include_bytes!("../shaders/openpal4/pal4_bump_reflection.vita.vert"),
        frag: concat!(
            include_str!("../shaders/openpal4/fog.vita.cg"),
            include_str!("../shaders/openpal4/pal4_bump_reflection.vita.frag"),
        )
        .as_bytes(),
    },
    #[cfg(not(vita))]
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

#[cfg(all(any(feature = "pal3-runtime", feature = "pal5-runtime"), any(vulkan,wgpu_web)))]
pub(crate) static PAL3_QUAD_VERT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal3_quad.vert.spv"));
#[cfg(all(any(feature = "pal3-runtime", feature = "pal5-runtime"), any(vulkan,wgpu_web)))]
static PAL3_QUAD_FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal3_quad.frag.spv"));

/// Clip-space textured quad program used by PAL3 effects and as a fallback
/// depth-visibility probe.
#[cfg(any(feature = "pal3-runtime", feature = "pal5-runtime"))]
pub static PAL3_QUAD_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal3.quad",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::DIFFUSE_ARGB)
        .union(VertexComponents::TEXCOORD),
    blend_alpha: BlendAlphaPolicy::StraightAlpha,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::None,
    color_override: ColorOverridePolicy::Unsupported,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[],
    #[cfg(any(vulkan,wgpu_web))]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL3_QUAD_VERT,
        frag: PAL3_QUAD_FRAG,
    },
    #[cfg(not(any(vulkan,wgpu_web)))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

#[cfg(all(feature = "renderware", vulkan))]
static PAL5_ACTOR_LIT_VERT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal5_actor_lit.vert.spv"));
#[cfg(all(feature = "renderware", vulkan))]
static PAL5_ACTOR_LIT_FRAG: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal5_actor_lit.frag.spv"));
#[cfg(all(feature = "renderware", vulkan))]
static PAL5_NORMAL_LIT_VERT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal5_normal_lit.vert.spv"));
#[cfg(all(feature = "renderware", vulkan))]
static PAL5_NORMAL_LIT_FRAG: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal5_normal_lit.frag.spv"));
#[cfg(all(feature = "renderware", vulkan))]
static PAL5_PRELIT_LIT_VERT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal5_prelit_lit.vert.spv"));
#[cfg(all(feature = "renderware", vulkan))]
static PAL5_PRELIT_LIT_FRAG: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal5_prelit_lit.frag.spv"));
#[cfg(all(feature = "renderware", vulkan))]
static PAL5_PRELIT_GLOSS_VERT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal5_prelit_gloss.vert.spv"));
#[cfg(all(feature = "renderware", vulkan))]
static PAL5_PRELIT_GLOSS_FRAG: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal5_prelit_gloss.frag.spv"));

/// RenderWare static gloss with vertex lighting and optional directional shadows.
#[cfg(feature = "renderware")]
pub static STATIC_VERTEX_GLOSS_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal5.static_vertex_gloss",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::NORMAL)
        .union(VertexComponents::TEXCOORD),
    blend_alpha: BlendAlphaPolicy::Standard,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::CutoutTransformUv,
    color_override: ColorOverridePolicy::Unsupported,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[(5, 1)],
    #[cfg(vulkan)]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL5_ACTOR_LIT_VERT,
        frag: PAL5_ACTOR_LIT_FRAG,
    },
    #[cfg(not(vulkan))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

/// PAL5 plain gameplay skin: vertex Lambert and local lights, without gloss.
#[cfg(feature = "renderware")]
pub static PAL5_SKIN_LIT_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal5.skin_lit",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::NORMAL)
        .union(VertexComponents::TEXCOORD),
    blend_alpha: BlendAlphaPolicy::Standard,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::CutoutTransformUv,
    color_override: ColorOverridePolicy::Unsupported,
    surface_role: SurfaceRole::DeferredSkin,
    custom_spec_constants: &[(6, 1)],
    #[cfg(all(vulkan, feature = "pal5-runtime"))]
    vulkan: VulkanProgramArtifacts::SpirvWithWeightedSkin {
        vert: PAL5_ACTOR_LIT_VERT,
        frag: PAL5_ACTOR_LIT_FRAG,
        weighted_vert: include_bytes!(concat!(
            env!("OUT_DIR"),
            "/pal5_actor_lit_weighted.vert.spv"
        )),
    },
    #[cfg(all(vulkan, not(feature = "pal5-runtime")))]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL5_ACTOR_LIT_VERT,
        frag: PAL5_ACTOR_LIT_FRAG,
    },
    #[cfg(not(vulkan))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

/// Regular RenderWare lighting with baked vertex emissive color.
#[cfg(feature = "renderware")]
pub static PAL5_PRELIT_LIT_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal5.prelit_lit",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::NORMAL)
        .union(VertexComponents::DIFFUSE_ARGB)
        .union(VertexComponents::TEXCOORD),
    blend_alpha: BlendAlphaPolicy::StraightAlpha,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::CutoutTransformUv,
    color_override: ColorOverridePolicy::PrelitMultiplyAlpha,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[],
    #[cfg(vulkan)]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL5_PRELIT_LIT_VERT,
        frag: PAL5_PRELIT_LIT_FRAG,
    },
    #[cfg(not(vulkan))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

/// PAL5 rigid gloss with authored vertex RGBA for diffuse.
#[cfg(feature = "renderware")]
pub static PAL5_PRELIT_GLOSS_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal5.prelit_gloss",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::NORMAL)
        .union(VertexComponents::TEXCOORD)
        .union(VertexComponents::DIFFUSE_ARGB),
    blend_alpha: BlendAlphaPolicy::Standard,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::CutoutTransformUv,
    color_override: ColorOverridePolicy::Unsupported,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[],
    #[cfg(vulkan)]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL5_PRELIT_GLOSS_VERT,
        frag: PAL5_PRELIT_GLOSS_FRAG,
    },
    #[cfg(not(vulkan))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

/// PAL5 normal-mapped actor/prop shader.
#[cfg(feature = "renderware")]
pub static PAL5_NORMAL_LIT_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal5.normal_lit",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::NORMAL)
        .union(VertexComponents::TANGENT)
        .union(VertexComponents::TEXCOORD),
    blend_alpha: BlendAlphaPolicy::Standard,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::CutoutTransformUv,
    color_override: ColorOverridePolicy::Unsupported,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[],
    #[cfg(vulkan)]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL5_NORMAL_LIT_VERT,
        frag: PAL5_NORMAL_LIT_FRAG,
    },
    #[cfg(not(vulkan))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    vitagl: VitaGlProgramArtifacts::FallbackTextured,
};

/// PAL5 gameplay normal-mapped skin with vertex local lighting.
#[cfg(feature = "renderware")]
pub static PAL5_SKIN_NORMAL_LIT_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal5.skin_normal_lit",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::NORMAL)
        .union(VertexComponents::TANGENT)
        .union(VertexComponents::TEXCOORD),
    blend_alpha: BlendAlphaPolicy::Standard,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::CutoutTransformUv,
    color_override: ColorOverridePolicy::Unsupported,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[(6, 1)],
    #[cfg(vulkan)]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL5_NORMAL_LIT_VERT,
        frag: PAL5_NORMAL_LIT_FRAG,
    },
    #[cfg(not(vulkan))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

#[cfg(feature = "renderware")]
pub static PAL5_SKIN_NORMAL_LIT_A_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal5.skin_normal_lit_a",
    custom_spec_constants: &[(6, 1), (10, 1)],
    ..PAL5_SKIN_NORMAL_LIT_PROGRAM
};

#[cfg(feature = "renderware")]
pub static PAL5_SKIN_NORMAL_LIT_B_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal5.skin_normal_lit_b",
    custom_spec_constants: &[(6, 1), (10, 2)],
    ..PAL5_SKIN_NORMAL_LIT_PROGRAM
};

#[cfg(feature = "renderware")]
pub(crate) fn is_pal5_skin_normal_lit(program: radiance::rendering::ProgramKey) -> bool {
    program == PAL5_SKIN_NORMAL_LIT_PROGRAM.key()
        || program == PAL5_SKIN_NORMAL_LIT_A_PROGRAM.key()
        || program == PAL5_SKIN_NORMAL_LIT_B_PROGRAM.key()
}

/// PAL5 rigid MatFX bump with a light-aligned basis when shadows are disabled.
#[cfg(feature = "renderware")]
pub static PAL5_RIGID_NORMAL_LIT_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal5.rigid_normal_lit",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::NORMAL)
        .union(VertexComponents::TANGENT)
        .union(VertexComponents::TEXCOORD),
    blend_alpha: BlendAlphaPolicy::Standard,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::CutoutTransformUv,
    color_override: ColorOverridePolicy::Unsupported,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[(2, 1)],
    #[cfg(vulkan)]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL5_NORMAL_LIT_VERT,
        frag: PAL5_NORMAL_LIT_FRAG,
    },
    #[cfg(not(vulkan))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

/// Builds the diffuse + tangent-space-normal material used by PAL5.
#[cfg(feature = "renderware")]
pub struct Pal5NormalLitMaterialDef;
#[cfg(feature = "renderware")]
impl Pal5NormalLitMaterialDef {
    pub fn create_with_images_and_sampler(
        texture_name: &str,
        normal_name: &str,
        diffuse: Option<image::RgbaImage>,
        normal: Option<image::RgbaImage>,
        sampler: radiance::rendering::SamplerDef,
    ) -> radiance::rendering::MaterialDef {
        Self::create_lazy_with_sampler(texture_name, normal_name, || diffuse, || normal, sampler)
    }

    pub fn create_lazy_with_sampler(
        texture_name: &str,
        normal_name: &str,
        load_diffuse: impl FnOnce() -> Option<image::RgbaImage>,
        load_normal: impl FnOnce() -> Option<image::RgbaImage>,
        sampler: radiance::rendering::SamplerDef,
    ) -> radiance::rendering::MaterialDef {
        Self::create_lazy_with_samplers(
            texture_name,
            normal_name,
            load_diffuse,
            load_normal,
            [sampler.clone(), sampler],
        )
    }

    pub fn create_lazy_with_samplers(
        texture_name: &str,
        normal_name: &str,
        load_diffuse: impl FnOnce() -> Option<image::RgbaImage>,
        load_normal: impl FnOnce() -> Option<image::RgbaImage>,
        samplers: [radiance::rendering::SamplerDef; 2],
    ) -> radiance::rendering::MaterialDef {
        Self::create_lazy_for_program(
            &PAL5_NORMAL_LIT_PROGRAM,
            texture_name,
            normal_name,
            load_diffuse,
            load_normal,
            samplers,
        )
    }

    pub(crate) fn create_lazy_for_program(
        program: &'static ProgramDesc,
        texture_name: &str,
        normal_name: &str,
        load_diffuse: impl FnOnce() -> Option<image::RgbaImage>,
        load_normal: impl FnOnce() -> Option<image::RgbaImage>,
        samplers: [radiance::rendering::SamplerDef; 2],
    ) -> radiance::rendering::MaterialDef {
        use radiance::rendering::TextureStore;
        let diffuse = if is_pal5_skin_normal_lit(program.key()) {
            TextureStore::get_or_update_straight(texture_name, load_diffuse)
        } else {
            TextureStore::get_or_update(texture_name, load_diffuse)
        };
        let normal = TextureStore::get_or_update_straight(normal_name, load_normal);
        radiance::rendering::MaterialDef::builder(program)
            .debug_name("pal5_normal_lit_material")
            .textures_with_samplers(vec![diffuse, normal], samplers.into())
            .build()
    }
}

#[cfg(all(feature = "pal5-runtime", vulkan))]
static PAL5_WATER_VERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal5_water.vert.spv"));
#[cfg(all(feature = "pal5-runtime", vulkan))]
static PAL5_WATER_FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal5_water.frag.spv"));
#[cfg(all(feature = "pal5-runtime", vulkan))]
static TERRAIN_SPLAT_VERT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/terrain_splat.vert.spv"));
#[cfg(all(feature = "pal5-runtime", vulkan))]
static TERRAIN_SPLAT_FRAG: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/terrain_splat.frag.spv"));
#[cfg(all(feature = "pal5-runtime", vulkan))]
static GRASS_VERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/grass.vert.spv"));
#[cfg(all(feature = "pal5-runtime", vulkan))]
static GRASS_FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/grass.frag.spv"));

/// PAL5 animated water plane shader (`Shader/waterX2.vsh` / `waterX2.psh`).
#[cfg(feature = "pal5-runtime")]
pub static PAL5_WATER_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal5.water",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::TEXCOORD)
        .union(VertexComponents::DIFFUSE_ARGB),
    blend_alpha: BlendAlphaPolicy::Standard,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::Standard,
    color_override: ColorOverridePolicy::Unsupported,
    surface_role: SurfaceRole::Water,
    custom_spec_constants: &[],
    #[cfg(vulkan)]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL5_WATER_VERT,
        frag: PAL5_WATER_FRAG,
    },
    #[cfg(not(vulkan))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    vitagl: VitaGlProgramArtifacts::FallbackTextured,
};

/// PAL5 terrain multi-layer splat shader.
#[cfg(feature = "pal5-runtime")]
pub static TERRAIN_SPLAT_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal5.terrain_splat",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::NORMAL)
        .union(VertexComponents::TEXCOORD)
        .union(VertexComponents::DIFFUSE_ARGB),
    blend_alpha: BlendAlphaPolicy::Standard,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::Standard,
    color_override: ColorOverridePolicy::Unsupported,
    surface_role: SurfaceRole::Terrain,
    custom_spec_constants: &[],
    #[cfg(vulkan)]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: TERRAIN_SPLAT_VERT,
        frag: TERRAIN_SPLAT_FRAG,
    },
    #[cfg(not(vulkan))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    vitagl: VitaGlProgramArtifacts::FallbackTextured,
};

/// PAL5 grass-wind shader.
#[cfg(feature = "pal5-runtime")]
pub static GRASS_WIND_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal5.grass_wind",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::TEXCOORD)
        .union(VertexComponents::TEXCOORD2),
    blend_alpha: BlendAlphaPolicy::Standard,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::Standard,
    color_override: ColorOverridePolicy::Unsupported,
    surface_role: SurfaceRole::GrassWind,
    custom_spec_constants: &[],
    #[cfg(vulkan)]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: GRASS_VERT,
        frag: GRASS_FRAG,
    },
    #[cfg(not(vulkan))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    vitagl: VitaGlProgramArtifacts::FallbackTextured,
};

/// Builds a PAL5 grass-wind material ([`GRASS_WIND_PROGRAM`]).
#[cfg(feature = "pal5-runtime")]
pub struct GrassMaterialDef;
#[cfg(feature = "pal5-runtime")]
impl GrassMaterialDef {
    pub fn create_with_data(
        texture_name: &str,
        data: Option<Vec<u8>>,
        tint: [f32; 4],
        wind_strength: f32,
        wind_speed: f32,
    ) -> radiance::rendering::MaterialDef {
        let texture = radiance::rendering::TextureStore::get_or_update_opaque(texture_name, || {
            radiance::rendering::decode_texture_data(data)
        });
        Self::build_material(
            texture_name,
            texture,
            radiance::rendering::BlendMode::AlphaBlend,
            tint,
            wind_strength,
            wind_speed,
        )
    }

    pub fn create_with_image(
        texture_name: &str,
        image: Option<image::RgbaImage>,
        blend: radiance::rendering::BlendMode,
        tint: [f32; 4],
        wind_strength: f32,
        wind_speed: f32,
    ) -> radiance::rendering::MaterialDef {
        let texture = if blend == radiance::rendering::BlendMode::AlphaTest {
            radiance::rendering::TextureStore::get_or_update_straight(texture_name, || image)
        } else {
            radiance::rendering::TextureStore::get_or_update(texture_name, || image)
        };
        Self::build_material(
            texture_name,
            texture,
            blend,
            tint,
            wind_strength,
            wind_speed,
        )
    }

    fn build_material(
        texture_name: &str,
        texture: std::sync::Arc<radiance::rendering::TextureDef>,
        blend: radiance::rendering::BlendMode,
        tint: [f32; 4],
        wind_strength: f32,
        wind_speed: f32,
    ) -> radiance::rendering::MaterialDef {
        let mut params = radiance::rendering::MaterialParams::default();
        params.tint = tint;
        params.uv_scale = [wind_strength, wind_speed];
        if blend == radiance::rendering::BlendMode::AlphaTest {
            params.alpha_ref = 100.0 / 255.0;
            params.shadow_alpha_ref = 0.1;
        }

        radiance::rendering::MaterialDef::builder(&GRASS_WIND_PROGRAM)
            .debug_name(texture_name)
            .textures_with_samplers(
                vec![texture],
                vec![radiance::rendering::SamplerDef::default()],
            )
            .blend(blend)
            .cull(radiance::rendering::CullMode::None)
            .params(params)
            .build()
    }
}

/// `name` plus its raw `.dds`/`.tga` bytes (decoded raw so RGB is never
/// premultiplied and DXT5 alpha — PAL5's per-texel specular gloss mask —
/// survives intact).
#[cfg(feature = "pal5-runtime")]
pub struct TerrainLayer {
    pub name: String,
    pub data: Option<Vec<u8>>,
}

/// Builds a PAL5 terrain multi-layer splat material ([`TERRAIN_SPLAT_PROGRAM`]).
#[cfg(feature = "pal5-runtime")]
pub struct TerrainSplatMaterialDef;
#[cfg(feature = "pal5-runtime")]
impl TerrainSplatMaterialDef {
    fn sampled_layers(
        textures: &[std::sync::Arc<radiance::rendering::TextureDef>],
        active_layers: u8,
    ) -> f32 {
        // Only reuse layer zero for a trailing slot bound to the same texture.
        let active_layers = usize::from(active_layers.clamp(1, 4));
        (active_layers..4)
            .rev()
            .find(|&i| !std::sync::Arc::ptr_eq(&textures[0], &textures[i]))
            .map_or(active_layers, |i| i + 1) as f32
    }

    pub fn create(
        debug_name: &str,
        layers: [TerrainLayer; 4],
        weight_atlas_name: &str,
        weight_atlas: image::RgbaImage,
        active_layers: u8,
        tile_world: f32,
    ) -> radiance::rendering::MaterialDef {
        let mut textures: Vec<std::sync::Arc<radiance::rendering::TextureDef>> = layers
            .into_iter()
            .map(|layer| {
                radiance::rendering::TextureStore::get_or_update_raw(&layer.name, || {
                    radiance::rendering::decode_texture_data(layer.data)
                })
            })
            .collect();
        textures.push(radiance::rendering::TextureStore::get_or_update_raw(
            weight_atlas_name,
            || Some(weight_atlas),
        ));

        let samplers = vec![radiance::rendering::SamplerDef::default(); textures.len()];

        let mut params = radiance::rendering::MaterialParams::default();
        params.alpha_ref = Self::sampled_layers(&textures, active_layers);
        let inv_tile = if tile_world != 0.0 {
            1.0 / tile_world
        } else {
            0.0
        };
        params.uv_scale = [inv_tile, inv_tile];

        radiance::rendering::MaterialDef::builder(&TERRAIN_SPLAT_PROGRAM)
            .debug_name(debug_name)
            .textures_with_samplers(textures, samplers)
            .blend(radiance::rendering::BlendMode::Opaque)
            .cull(radiance::rendering::CullMode::None)
            .params(params)
            .build()
    }

    pub fn create_lazy(
        debug_name: &str,
        layer_names: [&str; 4],
        mut load_layer: impl FnMut(&str) -> Option<Vec<u8>>,
        weight_atlas: std::sync::Arc<radiance::rendering::TextureDef>,
        active_layers: u8,
        tile_world: f32,
    ) -> radiance::rendering::MaterialDef {
        let mut textures: Vec<std::sync::Arc<radiance::rendering::TextureDef>> = layer_names
            .into_iter()
            .map(|name| {
                radiance::rendering::TextureStore::get_or_update_raw(name, || {
                    radiance::rendering::decode_texture_data(load_layer(name))
                })
            })
            .collect();
        textures.push(weight_atlas);

        let samplers = vec![radiance::rendering::SamplerDef::default(); textures.len()];

        let mut params = radiance::rendering::MaterialParams::default();
        params.alpha_ref = Self::sampled_layers(&textures, active_layers);
        let inv_tile = if tile_world != 0.0 {
            1.0 / tile_world
        } else {
            0.0
        };
        params.uv_scale = [inv_tile, inv_tile];

        radiance::rendering::MaterialDef::builder(&TERRAIN_SPLAT_PROGRAM)
            .debug_name(debug_name)
            .textures_with_samplers(textures, samplers)
            .blend(radiance::rendering::BlendMode::Opaque)
            .cull(radiance::rendering::CullMode::None)
            .params(params)
            .build()
    }
}

#[cfg(all(test, feature = "renderware", vulkan))]
mod tests {
    use super::*;
    use radiance_shader_build::spirv_reflect::inspect_uniform_blocks;

    #[cfg(feature = "pal5-runtime")]
    #[test]
    fn pal5_terrain_samples_distinct_trailing_textures() {
        use radiance::rendering::TextureStore;

        let texture =
            |name| TextureStore::get_or_update_raw(name, || Some(image::RgbaImage::new(1, 1)));
        let base = texture("test/pal5/splat_base");
        let distinct = texture("test/pal5/splat_distinct");
        let mut layers = [base.clone(), base.clone(), base.clone(), base];
        assert_eq!(TerrainSplatMaterialDef::sampled_layers(&layers, 1), 1.0);
        layers[2] = distinct;
        assert_eq!(TerrainSplatMaterialDef::sampled_layers(&layers, 1), 3.0);
        assert_eq!(TerrainSplatMaterialDef::sampled_layers(&layers, 4), 4.0);
    }

    #[test]
    fn pal4_effect_spirv_ubo_layouts_match_radiance_abi() {
        let vert_blocks = inspect_uniform_blocks(PAL4_EFFECT_VERT).expect("valid vertex SPIR-V");
        let vert_frame = vert_blocks
            .iter()
            .find(|b| (b.set, b.binding) == (0, 0))
            .expect("vertex PerFrameUbo at set=0, binding=0");
        assert_eq!(vert_frame.member("view").unwrap().offset, 0);
        assert_eq!(vert_frame.member("proj").unwrap().offset, 64);

        let vert_instance = vert_blocks
            .iter()
            .find(|b| (b.set, b.binding) == (1, 0))
            .expect("vertex PerInstanceUbo at set=1, binding=0");
        assert_eq!(vert_instance.member("model").unwrap().offset, 0);

        let vert_material = vert_blocks
            .iter()
            .find(|b| (b.set, b.binding) == (3, 0))
            .expect("vertex MaterialParams at set=3, binding=0");
        assert_eq!(vert_material.member("tint").unwrap().offset, 0);
        assert_eq!(vert_material.member("misc").unwrap().offset, 16);
        assert_eq!(vert_material.member("uv_xform").unwrap().offset, 32);

        let frag_blocks = inspect_uniform_blocks(PAL4_EFFECT_FRAG).expect("valid fragment SPIR-V");
        let frag_frame = frag_blocks
            .iter()
            .find(|b| (b.set, b.binding) == (0, 0))
            .expect("fragment PerFrameUbo at set=0, binding=0");
        assert_eq!(frag_frame.member("view").unwrap().offset, 0);
        assert_eq!(frag_frame.member("proj").unwrap().offset, 64);
        assert_eq!(frag_frame.member("ambient").unwrap().offset, 128);
        let light_pos = frag_frame.member("lightPos").unwrap();
        assert_eq!(light_pos.offset, 144);
        assert_eq!(light_pos.array_stride, Some(16));
        let light_color = frag_frame.member("lightColor").unwrap();
        assert_eq!(light_color.offset, 400);
        assert_eq!(light_color.array_stride, Some(16));
        assert_eq!(frag_frame.member("sunDir").unwrap().offset, 656);
        assert_eq!(frag_frame.member("sunColor").unwrap().offset, 672);
        let light_vp = frag_frame.member("lightViewProj").unwrap();
        assert_eq!(light_vp.offset, 688);
        assert_eq!(light_vp.array_stride, Some(64));
        assert_eq!(frag_frame.member("cascadeSplits").unwrap().offset, 880);
        assert_eq!(frag_frame.member("shadowParams").unwrap().offset, 896);
        assert_eq!(frag_frame.member("fogColor").unwrap().offset, 912);
        assert_eq!(frag_frame.member("fogParams").unwrap().offset, 928);

        let frag_material = frag_blocks
            .iter()
            .find(|b| (b.set, b.binding) == (3, 0))
            .expect("fragment MaterialParams at set=3, binding=0");
        assert_eq!(frag_material.member("tint").unwrap().offset, 0);
        assert_eq!(frag_material.member("misc").unwrap().offset, 16);
        assert_eq!(frag_material.member("uv_xform").unwrap().offset, 32);
        assert_eq!(frag_material.member("ambient").unwrap().offset, 48);
    }

    #[test]
    fn pal5_spirv_ubo_layouts_match_radiance_abi() {
        for (name, spirv) in [
            ("pal5_actor_lit.vert", PAL5_ACTOR_LIT_VERT),
            ("pal5_actor_lit.frag", PAL5_ACTOR_LIT_FRAG),
            ("pal5_normal_lit.vert", PAL5_NORMAL_LIT_VERT),
            ("pal5_normal_lit.frag", PAL5_NORMAL_LIT_FRAG),
            ("pal5_prelit_lit.vert", PAL5_PRELIT_LIT_VERT),
            ("pal5_prelit_lit.frag", PAL5_PRELIT_LIT_FRAG),
            ("pal5_prelit_gloss.vert", PAL5_PRELIT_GLOSS_VERT),
            ("pal5_prelit_gloss.frag", PAL5_PRELIT_GLOSS_FRAG),
        ] {
            let blocks = inspect_uniform_blocks(spirv).unwrap_or_else(|e| panic!("{name}: {e}"));
            let frame = blocks
                .iter()
                .find(|b| (b.set, b.binding) == (0, 0))
                .unwrap_or_else(|| panic!("{name}: missing PerFrameUbo"));
            assert_eq!(frame.member("view").unwrap().offset, 0, "{name}");
            assert_eq!(frame.member("proj").unwrap().offset, 64, "{name}");
            if let Some(m) = frame.member("pal5StaticGlossLift") {
                assert_eq!(m.offset, 1024, "{name}");
            }
            if let Some(m) = frame.member("pal5SkinLighting") {
                assert_eq!(m.offset, 1040, "{name}");
            }
            if let Some(m) = frame.member("pal5PrelitAmbient") {
                assert_eq!(m.offset, 1056, "{name}");
            }
            if let Some(m) = frame.member("pal5PrelitSun") {
                assert_eq!(m.offset, 1072, "{name}");
            }
            if let Some(m) = frame.member("pal5Unshadowed") {
                assert_eq!(m.offset, 1088, "{name}");
            }
            let material = blocks
                .iter()
                .find(|b| (b.set, b.binding) == (3, 0))
                .unwrap_or_else(|| panic!("{name}: missing MaterialParams"));
            assert_eq!(material.member("tint").unwrap().offset, 0, "{name}");
            assert_eq!(material.member("misc").unwrap().offset, 16, "{name}");
            if let Some(m) = material.member("uv_xform") {
                assert_eq!(m.offset, 32, "{name}");
            }
        }
    }

    #[cfg(feature = "pal5-runtime")]
    #[test]
    fn pal5_runtime_spirv_ubo_layouts_match_radiance_abi() {
        for (name, spirv) in [
            ("pal5_water.vert", PAL5_WATER_VERT),
            ("pal5_water.frag", PAL5_WATER_FRAG),
            ("terrain_splat.vert", TERRAIN_SPLAT_VERT),
            ("terrain_splat.frag", TERRAIN_SPLAT_FRAG),
            ("grass.vert", GRASS_VERT),
            ("grass.frag", GRASS_FRAG),
        ] {
            let blocks = inspect_uniform_blocks(spirv).unwrap_or_else(|e| panic!("{name}: {e}"));
            let frame = blocks
                .iter()
                .find(|b| (b.set, b.binding) == (0, 0))
                .unwrap_or_else(|| panic!("{name}: missing PerFrameUbo"));
            assert_eq!(frame.member("view").unwrap().offset, 0, "{name}");
            assert_eq!(frame.member("proj").unwrap().offset, 64, "{name}");
            if let Some(material) = blocks.iter().find(|b| (b.set, b.binding) == (3, 0)) {
                assert_eq!(material.member("tint").unwrap().offset, 0, "{name}");
                assert_eq!(material.member("misc").unwrap().offset, 16, "{name}");
                if let Some(m) = material.member("uv_xform") {
                    assert_eq!(m.offset, 32, "{name}");
                }
            }
        }
    }

    #[cfg(feature = "pal5-runtime")]
    #[test]
    fn pal5_weighted_skin_keeps_plain_draw_uniform_offsets() {
        let weighted = include_bytes!(concat!(
            env!("OUT_DIR"),
            "/pal5_actor_lit_weighted.vert.spv"
        ));
        let plain = inspect_uniform_blocks(PAL5_ACTOR_LIT_VERT).unwrap();
        let weighted = inspect_uniform_blocks(weighted).unwrap();
        for block in plain {
            let variant = weighted
                .iter()
                .find(|b| (b.set, b.binding) == (block.set, block.binding))
                .unwrap();
            for name in [
                "model",
                "treeWind",
                "shadowParams",
                "uv_xform",
                "skinAmbient",
            ] {
                if let Some(member) = block.member(name) {
                    assert_eq!(
                        variant.member(name).unwrap().offset,
                        member.offset,
                        "{name}"
                    );
                }
            }
        }
        let models = weighted
            .iter()
            .find(|b| (b.set, b.binding) == (1, 0))
            .unwrap();
        assert_eq!(models.member("skinPaletteRange").unwrap().offset, 240);
    }
}
