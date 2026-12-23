//! Game-owned shader program descriptors compiled into `yaobow/shared` and
//! passed to `radiance` via [`radiance::rendering::ProgramDesc`].

#[cfg(feature = "renderware")]
use radiance::rendering::{
    BlendAlphaPolicy, ColorOverridePolicy, ProgramDesc, ShadowCasterPolicy, VertexComponents,
    VitaGlProgramArtifacts, VulkanProgramArtifacts,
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
    shadow_caster: ShadowCasterPolicy::CutoutTransformUv,
    color_override: ColorOverridePolicy::PrelitTintFlag,
    #[cfg(vulkan)]
    vulkan: VulkanProgramArtifacts::Spirv {
        vert: PAL4_EFFECT_VERT,
        frag: PAL4_EFFECT_FRAG,
    },
    #[cfg(not(vulkan))]
    vulkan: VulkanProgramArtifacts::Unsupported,
    vitagl: VitaGlProgramArtifacts::Unsupported,
};

#[cfg(all(test, feature = "renderware", vulkan))]
mod tests {
    use super::*;
    use radiance_shader_build::spirv_reflect::inspect_uniform_blocks;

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
}
