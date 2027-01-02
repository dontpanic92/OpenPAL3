//! PAL3 / PAL3A shader program descriptors compiled into `yaobow/shared`.

pub use crate::programs::PAL3_QUAD_PROGRAM;

use radiance::rendering::{
    BillboardMode, BlendAlphaPolicy, ColorOverridePolicy, ProgramDesc, ShadowCasterPolicy,
    SurfaceRole, VertexComponents, VitaGlProgramArtifacts, VulkanProgramArtifacts,
};

#[cfg(vitagl)]
macro_rules! world_cg {
    ($variant:literal, $vert:literal, $frag:literal) => {
        VitaGlProgramArtifacts::Cg {
            vert: concat!(
                $variant,
                include_str!("../../../shaders/openpal3/world.vita.cg"),
                include_str!("../../../shaders/openpal3/lighting.vita.cg"),
                include_str!($vert),
            )
            .as_bytes(),
            frag: concat!(
                $variant,
                include_str!("../../../shaders/openpal3/fog.vita.cg"),
                include_str!($frag),
            )
            .as_bytes(),
        }
    };
}

#[cfg(vitagl)]
macro_rules! object_cg {
    ($variant:literal) => {
        world_cg!(
            $variant,
            "../../../shaders/openpal3/object.vita.vert",
            "../../../shaders/openpal3/object.vita.frag"
        )
    };
}

#[cfg(vitagl)]
macro_rules! sprite_cg {
    ($variant:literal) => {
        VitaGlProgramArtifacts::Cg {
            vert: concat!(
                include_str!("../../../shaders/openpal3/world.vita.cg"),
                include_str!("../../../shaders/openpal3/sprite.vita.vert"),
            )
            .as_bytes(),
            frag: concat!(
                $variant,
                include_str!("../../../shaders/openpal3/sprite.vita.frag")
            )
            .as_bytes(),
        }
    };
}

#[cfg(any(vulkan,wgpu_web))]
static PAL3_ACTOR_VERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal3_actor.vert.spv"));
#[cfg(any(vulkan,wgpu_web))]
static PAL3_ACTOR_FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal3_actor.frag.spv"));

#[cfg(any(vulkan,wgpu_web))]
static PAL3_GEOM_VERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal3_geom.vert.spv"));
#[cfg(any(vulkan,wgpu_web))]
static PAL3_GEOM_FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal3_geom.frag.spv"));

#[cfg(any(vulkan,wgpu_web))]
static PAL3_LIGHTMAP_VERT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal3_lightmap.vert.spv"));
#[cfg(any(vulkan,wgpu_web))]
static PAL3_LIGHTMAP_FRAG: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal3_lightmap.frag.spv"));

#[cfg(any(vulkan,wgpu_web))]
static PAL3_PROP_VERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal3_prop.vert.spv"));
#[cfg(any(vulkan,wgpu_web))]
static PAL3_PROP_FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal3_prop.frag.spv"));

#[cfg(any(vulkan,wgpu_web))]
static PAL3_PARTICLE_FRAG: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal3_particle.frag.spv"));

#[cfg(any(vulkan,wgpu_web))]
static PAL3A_SHADOW_VERT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal3a_shadow.vert.spv"));
#[cfg(any(vulkan,wgpu_web))]
static PAL3A_SHADOW_FRAG: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal3a_shadow.frag.spv"));

#[cfg(any(vulkan,wgpu_web))]
static PAL3_SCENE_SPRITE_VERT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal3_scene_sprite.vert.spv"));
#[cfg(any(vulkan,wgpu_web))]
static PAL3_SCENE_SPRITE_FRAG: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal3_scene_sprite.frag.spv"));

pub static PAL3_ACTOR_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal3.actor",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::NORMAL)
        .union(VertexComponents::TEXCOORD),
    blend_alpha: BlendAlphaPolicy::Standard,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: true,
    uses_instance_lights: true,
    shadow_caster: ShadowCasterPolicy::Standard,
    color_override: ColorOverridePolicy::Unsupported,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[],
    #[cfg(any(vulkan,wgpu_web))]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL3_ACTOR_VERT,
        frag: PAL3_ACTOR_FRAG,
    },
    #[cfg(not(any(vulkan,wgpu_web)))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    #[cfg(vitagl)]
    vitagl: object_cg!("#define ACTOR\n"),
    #[cfg(not(vitagl))]
    vitagl: VitaGlProgramArtifacts::FallbackTextured,
};

pub static PAL3_MSH_ACTOR_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal3.actor.msh",
    custom_spec_constants: &[(11, 1)],
    ..PAL3_ACTOR_PROGRAM
};

pub static PAL3_MV3_ACTOR_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal3.actor.mv3",
    custom_spec_constants: &[(10, 1), (11, 1)],
    #[cfg(vitagl)]
    vitagl: object_cg!("#define ACTOR\n#define MV3\n"),
    ..PAL3_ACTOR_PROGRAM
};

pub static PAL3_GEOM_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal3.geom",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::NORMAL)
        .union(VertexComponents::TEXCOORD)
        .union(VertexComponents::DIFFUSE_ARGB),
    blend_alpha: BlendAlphaPolicy::Standard,
    alpha_test_disables_blend: true,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: true,
    shadow_caster: ShadowCasterPolicy::Standard,
    color_override: ColorOverridePolicy::Unsupported,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[],
    #[cfg(any(vulkan,wgpu_web))]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL3_GEOM_VERT,
        frag: PAL3_GEOM_FRAG,
    },
    #[cfg(not(any(vulkan,wgpu_web)))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    #[cfg(vitagl)]
    vitagl: object_cg!("#define PRELIT\n"),
    #[cfg(not(vitagl))]
    vitagl: VitaGlProgramArtifacts::FallbackTextured,
};

pub static PAL3_LIGHTMAP_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal3.lightmap",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::NORMAL)
        .union(VertexComponents::TEXCOORD)
        .union(VertexComponents::TEXCOORD2),
    blend_alpha: BlendAlphaPolicy::AdditiveOne,
    alpha_test_disables_blend: true,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: true,
    shadow_caster: ShadowCasterPolicy::Standard,
    color_override: ColorOverridePolicy::Unsupported,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[],
    #[cfg(any(vulkan,wgpu_web))]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL3_LIGHTMAP_VERT,
        frag: PAL3_LIGHTMAP_FRAG,
    },
    #[cfg(not(any(vulkan,wgpu_web)))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    #[cfg(vitagl)]
    vitagl: world_cg!(
        "",
        "../../../shaders/openpal3/lightmap.vita.vert",
        "../../../shaders/openpal3/lightmap.vita.frag"
    ),
    #[cfg(not(vitagl))]
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

pub static PAL3_PROP_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal3.prop",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::NORMAL)
        .union(VertexComponents::TEXCOORD),
    blend_alpha: BlendAlphaPolicy::Standard,
    alpha_test_disables_blend: true,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::Standard,
    color_override: ColorOverridePolicy::Unsupported,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[],
    #[cfg(any(vulkan,wgpu_web))]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL3_PROP_VERT,
        frag: PAL3_PROP_FRAG,
    },
    #[cfg(not(any(vulkan,wgpu_web)))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    #[cfg(vitagl)]
    vitagl: object_cg!(""),
    #[cfg(not(vitagl))]
    vitagl: VitaGlProgramArtifacts::FallbackTextured,
};

pub static PAL3_PARTICLE_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal3.particle",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::DIFFUSE_ARGB)
        .union(VertexComponents::TEXCOORD),
    blend_alpha: BlendAlphaPolicy::StraightAlphaAdditiveOne,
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
        vert: crate::programs::PAL3_QUAD_VERT,
        frag: PAL3_PARTICLE_FRAG,
    },
    #[cfg(not(any(vulkan,wgpu_web)))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

pub static PAL3A_SHADOW_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal3.pal3a_shadow",
    vertex_components: VertexComponents::POSITION.union(VertexComponents::TEXCOORD),
    blend_alpha: BlendAlphaPolicy::StraightAlphaOnly,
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
        vert: PAL3A_SHADOW_VERT,
        frag: PAL3A_SHADOW_FRAG,
    },
    #[cfg(not(any(vulkan,wgpu_web)))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    #[cfg(vitagl)]
    vitagl: sprite_cg!("#define ROLE_SHADOW\n"),
    #[cfg(not(vitagl))]
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

pub static PAL3_SCENE_SPRITE_PROGRAM: ProgramDesc = ProgramDesc {
    id: "openpal3.scene_sprite",
    vertex_components: VertexComponents::POSITION.union(VertexComponents::TEXCOORD),
    blend_alpha: BlendAlphaPolicy::StraightAlpha,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::ViewAligned,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::None,
    color_override: ColorOverridePolicy::Unsupported,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[],
    #[cfg(any(vulkan,wgpu_web))]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL3_SCENE_SPRITE_VERT,
        frag: PAL3_SCENE_SPRITE_FRAG,
    },
    #[cfg(not(any(vulkan,wgpu_web)))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    #[cfg(vitagl)]
    vitagl: sprite_cg!(""),
    #[cfg(not(vitagl))]
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

#[cfg(all(test, vulkan))]
mod tests {
    use super::*;
    use radiance_shader_build::spirv_reflect::inspect_uniform_blocks;

    #[test]
    fn pal3_spirv_ubo_layouts_match_radiance_abi() {
        for (name, bytes) in [
            ("pal3_actor.vert", PAL3_ACTOR_VERT),
            ("pal3_actor.frag", PAL3_ACTOR_FRAG),
            ("pal3_geom.vert", PAL3_GEOM_VERT),
            ("pal3_geom.frag", PAL3_GEOM_FRAG),
            ("pal3_lightmap.vert", PAL3_LIGHTMAP_VERT),
            ("pal3_lightmap.frag", PAL3_LIGHTMAP_FRAG),
            ("pal3_prop.vert", PAL3_PROP_VERT),
            ("pal3_prop.frag", PAL3_PROP_FRAG),
            ("pal3_quad.vert", crate::programs::PAL3_QUAD_VERT),
            ("pal3_particle.frag", PAL3_PARTICLE_FRAG),
            ("pal3a_shadow.vert", PAL3A_SHADOW_VERT),
            ("pal3a_shadow.frag", PAL3A_SHADOW_FRAG),
            ("pal3_scene_sprite.vert", PAL3_SCENE_SPRITE_VERT),
            ("pal3_scene_sprite.frag", PAL3_SCENE_SPRITE_FRAG),
        ] {
            let blocks = inspect_uniform_blocks(bytes)
                .unwrap_or_else(|e| panic!("failed to parse SPIR-V for {name}: {e}"));
            if let Some(frame) = blocks.iter().find(|b| (b.set, b.binding) == (0, 0)) {
                if let Some(m) = frame.member("view") {
                    assert_eq!(m.offset, 0, "{name}: view offset");
                }
                if let Some(m) = frame.member("proj") {
                    assert_eq!(m.offset, 64, "{name}: proj offset");
                }
                if let Some(m) = frame.member("pal3FogParams") {
                    assert_eq!(m.offset, 960, "{name}: pal3FogParams offset");
                }
                if let Some(m) = frame.member("pal3FogColor") {
                    assert_eq!(m.offset, 976, "{name}: pal3FogColor offset");
                }
            }
            if let Some(mat) = blocks.iter().find(|b| (b.set, b.binding) == (3, 0)) {
                if let Some(m) = mat.member("tint") {
                    assert_eq!(m.offset, 0, "{name}: mat.tint offset");
                }
                if let Some(m) = mat.member("misc") {
                    assert_eq!(m.offset, 16, "{name}: mat.misc offset");
                }
                if let Some(m) = mat.member("pal3Flags") {
                    assert_eq!(m.offset, 240, "{name}: mat.pal3Flags offset");
                }
            }
        }
    }
}
