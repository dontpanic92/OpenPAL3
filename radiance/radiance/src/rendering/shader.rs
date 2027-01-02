use super::{
    BillboardMode, BlendAlphaPolicy, ColorOverridePolicy, ProgramDesc, ShadowCasterPolicy,
    SurfaceRole, VertexComponents, VitaGlProgramArtifacts, VulkanProgramArtifacts,
};

pub trait Shader {
    fn name(&self) -> &str;
}

/// Built-in unlit textured program (`simple_triangle`).
pub static TEXTURED_NO_LIGHT_PROGRAM: ProgramDesc = ProgramDesc {
    id: "radiance.textured_no_light",
    vertex_components: VertexComponents::POSITION.union(VertexComponents::TEXCOORD),
    blend_alpha: BlendAlphaPolicy::Standard,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::CutoutTransformUv,
    color_override: ColorOverridePolicy::PrelitTintFlag,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[],
    #[cfg(any(vulkan,wgpu_web))]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: include_bytes!(concat!(env!("OUT_DIR"), "/simple_triangle.vert.spv")),
        frag: include_bytes!(concat!(env!("OUT_DIR"), "/simple_triangle.frag.spv")),
    },
    #[cfg(not(any(vulkan,wgpu_web)))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    #[cfg(vitagl)]
    vitagl: VitaGlProgramArtifacts::Cg {
        vert: include_bytes!("vitagl/shaders/simple_triangle.vert"),
        frag: include_bytes!("vitagl/shaders/simple_triangle.frag"),
    },
    #[cfg(not(vitagl))]
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

/// Built-in dual-UV lightmap program (`lightmap_texture`).
pub static TEXTURED_LIGHTMAP_PROGRAM: ProgramDesc = ProgramDesc {
    id: "radiance.textured_lightmap",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::TEXCOORD)
        .union(VertexComponents::TEXCOORD2),
    blend_alpha: BlendAlphaPolicy::Standard,
    alpha_test_disables_blend: false,
    billboard: BillboardMode::None,
    supports_actor_alpha_tint: false,
    uses_instance_lights: false,
    shadow_caster: ShadowCasterPolicy::CutoutTransformUv,
    color_override: ColorOverridePolicy::PrelitTintFlag,
    surface_role: SurfaceRole::Standard,
    custom_spec_constants: &[],
    #[cfg(any(vulkan,wgpu_web))]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: include_bytes!(concat!(env!("OUT_DIR"), "/lightmap_texture.vert.spv")),
        frag: include_bytes!(concat!(env!("OUT_DIR"), "/lightmap_texture.frag.spv")),
    },
    #[cfg(not(any(vulkan,wgpu_web)))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    #[cfg(vitagl)]
    vitagl: VitaGlProgramArtifacts::Cg {
        vert: include_bytes!("vitagl/shaders/lightmap_texture.vert"),
        frag: include_bytes!("vitagl/shaders/lightmap_texture.frag"),
    },
    #[cfg(not(vitagl))]
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

/// Built-in lit secondary UV texture alpha-masked by an animated primary UV texture (`dual_uv`).
pub static TEXTURED_DUAL_UV_PROGRAM: ProgramDesc = ProgramDesc {
    id: "radiance.textured_dual_uv",
    vertex_components: VertexComponents::POSITION
        .union(VertexComponents::NORMAL)
        .union(VertexComponents::TEXCOORD)
        .union(VertexComponents::TEXCOORD2),
    blend_alpha: BlendAlphaPolicy::Standard,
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
        vert: include_bytes!(concat!(env!("OUT_DIR"), "/dual_uv.vert.spv")),
        frag: include_bytes!(concat!(env!("OUT_DIR"), "/dual_uv.frag.spv")),
    },
    #[cfg(not(any(vulkan,wgpu_web)))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

/// Built-in per-vertex Y-gradient debug program (`gradient_y`).
pub static GRADIENT_Y_PROGRAM: ProgramDesc = ProgramDesc {
    id: "radiance.gradient_y",
    vertex_components: VertexComponents::POSITION.union(VertexComponents::TEXCOORD),
    blend_alpha: BlendAlphaPolicy::Standard,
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
        vert: include_bytes!(concat!(env!("OUT_DIR"), "/gradient_y.vert.spv")),
        frag: include_bytes!(concat!(env!("OUT_DIR"), "/gradient_y.frag.spv")),
    },
    #[cfg(not(any(vulkan,wgpu_web)))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    #[cfg(vitagl)]
    vitagl: VitaGlProgramArtifacts::Cg {
        vert: include_bytes!("vitagl/shaders/gradient_y.vert"),
        frag: include_bytes!("vitagl/shaders/gradient_y.frag"),
    },
    #[cfg(not(vitagl))]
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

/// Built-in dynamically-lit textured program (`actor_lit`).
pub static TEXTURED_DYNAMIC_LIT_PROGRAM: ProgramDesc = ProgramDesc {
    id: "radiance.textured_dynamic_lit",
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
    custom_spec_constants: &[],
    #[cfg(any(vulkan,wgpu_web))]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: include_bytes!(concat!(env!("OUT_DIR"), "/actor_lit.vert.spv")),
        frag: include_bytes!(concat!(env!("OUT_DIR"), "/actor_lit.frag.spv")),
    },
    #[cfg(not(any(vulkan,wgpu_web)))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    // VitaGL has no per-pixel lit shader yet; fall back to unlit textured while keeping NORMAL stride.
    vitagl: VitaGlProgramArtifacts::FallbackTextured,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn builtin_programs_are_engine_scoped_and_unique() {
        let builtins: [&ProgramDesc; 5] = [
            &TEXTURED_NO_LIGHT_PROGRAM,
            &TEXTURED_LIGHTMAP_PROGRAM,
            &TEXTURED_DUAL_UV_PROGRAM,
            &GRADIENT_Y_PROGRAM,
            &TEXTURED_DYNAMIC_LIT_PROGRAM,
        ];
        let mut keys = HashSet::new();
        for desc in builtins {
            assert!(
                desc.id.starts_with("radiance."),
                "built-in program '{}' must stay under the radiance.* namespace",
                desc.id
            );
            assert!(
                keys.insert(desc.key()),
                "duplicate built-in program key: '{}'",
                desc.id
            );
        }
    }
}
