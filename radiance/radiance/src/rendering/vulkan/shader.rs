use super::device::Device;
use crate::rendering::vertex_buffer::{VertexComponents, VertexComponentsLayout};
use crate::rendering::{
    ProgramDesc, ProgramSpec, Shader, ShaderProgram, VulkanProgramArtifacts,
    shader::ShaderProgramData,
};
use ash::vk;
use std::error::Error;
use std::rc::Rc;

pub struct VulkanShader {
    device: Rc<Device>,
    vertex_component_layout: VertexComponentsLayout,
    vert_shader: vk::ShaderModule,
    frag_shader: vk::ShaderModule,
    name: String,
}

impl Shader for VulkanShader {
    fn name(&self) -> &str {
        &self.name
    }
}

impl VulkanShader {
    pub fn new(shader: ShaderProgram, device: Rc<Device>) -> Result<Self, Box<dyn Error>> {
        let data = get_shader_proram_data(shader);
        Self::from_parts(
            data.name,
            data.vert_src,
            data.frag_src,
            data.components,
            device,
        )
    }

    pub fn from_desc(desc: &ProgramDesc, device: Rc<Device>) -> Result<Self, Box<dyn Error>> {
        let VulkanProgramArtifacts::Spirv { vert, frag } = desc.vulkan else {
            return Err(format!("program '{}' has no Vulkan SPIR-V artifacts", desc.id).into());
        };
        Self::from_parts(desc.id, vert, frag, desc.vertex_components, device)
    }

    pub fn from_spec(spec: ProgramSpec, device: Rc<Device>) -> Result<Self, Box<dyn Error>> {
        match spec {
            ProgramSpec::Builtin(shader) => Self::new(shader, device),
            ProgramSpec::Custom(desc) => Self::from_desc(desc, device),
        }
    }

    fn from_parts(
        name: &str,
        vert_src: &[u8],
        frag_src: &[u8],
        components: VertexComponents,
        device: Rc<Device>,
    ) -> Result<Self, Box<dyn Error>> {
        let vert_shader = Self::create_shader_module_from_memory(&device, vert_src)?;
        let frag_shader = Self::create_shader_module_from_memory(&device, frag_src)?;

        Ok(Self {
            device,
            vertex_component_layout: VertexComponentsLayout::from_components(components),
            vert_shader,
            frag_shader,
            name: name.to_owned(),
        })
    }

    pub fn get_binding_description(&self) -> vk::VertexInputBindingDescription {
        vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(self.vertex_component_layout.size() as u32)
            .input_rate(vk::VertexInputRate::VERTEX)
    }

    // A better way: reflect shader code to get the desciprtions automatically
    pub fn get_attribute_descriptions(&self) -> Vec<vk::VertexInputAttributeDescription> {
        let mut descs = vec![];

        if let Some(position_offset) = self
            .vertex_component_layout
            .get_offset(VertexComponents::POSITION)
        {
            let pos_attr = vk::VertexInputAttributeDescription::default()
                .offset(position_offset as u32)
                .binding(0)
                .location(0)
                .format(vk::Format::R32G32B32_SFLOAT);

            descs.push(pos_attr);
        }

        if let Some(normal_offset) = self
            .vertex_component_layout
            .get_offset(VertexComponents::NORMAL)
        {
            let normal_attr = vk::VertexInputAttributeDescription::default()
                .offset(normal_offset as u32)
                .binding(0)
                .location(1)
                .format(vk::Format::R32G32B32_SFLOAT);

            descs.push(normal_attr);
        }

        if let Some(tangent_offset) = self
            .vertex_component_layout
            .get_offset(VertexComponents::TANGENT)
        {
            descs.push(
                vk::VertexInputAttributeDescription::default()
                    .offset(tangent_offset as u32)
                    .binding(0)
                    .location(3)
                    .format(vk::Format::R32G32B32_SFLOAT),
            );
        }

        if let Some(texcoord_offset) = self
            .vertex_component_layout
            .get_offset(VertexComponents::TEXCOORD)
        {
            let tex_attr = vk::VertexInputAttributeDescription::default()
                .offset(texcoord_offset as u32)
                .binding(0)
                .location(2)
                .format(vk::Format::R32G32_SFLOAT);

            descs.push(tex_attr);
        }

        if let Some(texcoord2_offset) = self
            .vertex_component_layout
            .get_offset(VertexComponents::TEXCOORD2)
        {
            let texcoord2_attr = vk::VertexInputAttributeDescription::default()
                .offset(texcoord2_offset as u32)
                .binding(0)
                .location(3)
                .format(vk::Format::R32G32_SFLOAT);

            descs.push(texcoord2_attr);
        }

        if let Some(offset) = self
            .vertex_component_layout
            .get_offset(VertexComponents::DIFFUSE_ARGB)
        {
            descs.push(
                vk::VertexInputAttributeDescription::default()
                    .offset(offset as u32)
                    .binding(0)
                    .location(4)
                    .format(vk::Format::R32_UINT),
            );
        }

        descs
    }

    pub fn vk_vert_shader_module(&self) -> vk::ShaderModule {
        self.vert_shader
    }

    pub fn vk_frag_shader_module(&self) -> vk::ShaderModule {
        self.frag_shader
    }

    fn create_shader_module_from_memory(
        device: &Rc<Device>,
        code: &[u8],
    ) -> Result<vk::ShaderModule, Box<dyn Error>> {
        // SPIR-V is a stream of 32-bit words. `include_bytes!` only
        // guarantees byte alignment, so re-interpreting the buffer
        // in place as `&[u32]` can panic on the new (1.87+)
        // `slice::from_raw_parts` alignment check whenever the
        // linker happens to place the bytes at a non-`u32`-aligned
        // address (intermittent crash at startup on macOS). Copy
        // into an owned `Vec<u32>` — guaranteed `u32`-aligned —
        // before handing to `ShaderModuleCreateInfo`. The cost is a
        // few KB per shader at startup, paid once.
        assert!(
            code.len() % std::mem::size_of::<u32>() == 0,
            "SPIR-V blob length must be a multiple of 4 bytes",
        );
        let mut code_u32: Vec<u32> = vec![0; code.len() / 4];
        // SAFETY: dst is u32-aligned (Vec); src is any-aligned u8.
        // copy_nonoverlapping does not require alignment of src.
        unsafe {
            std::ptr::copy_nonoverlapping(
                code.as_ptr(),
                code_u32.as_mut_ptr().cast::<u8>(),
                code.len(),
            );
        }
        let create_info = vk::ShaderModuleCreateInfo::default().code(&code_u32);
        Ok(device.create_shader_module(&create_info)?)
    }
}

impl Drop for VulkanShader {
    fn drop(&mut self) {
        self.device.destroy_shader_module(self.vert_shader);
        self.device.destroy_shader_module(self.frag_shader);
    }
}

static SIMPLE_TRIANGLE_VERT: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/simple_triangle.vert.spv"));
static SIMPLE_TRIANGLE_FRAG: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/simple_triangle.frag.spv"));
static LIGHTMAP_TEXTURE_VERT: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/lightmap_texture.vert.spv"));
static LIGHTMAP_TEXTURE_FRAG: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/lightmap_texture.frag.spv"));
static DUAL_UV_VERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dual_uv.vert.spv"));
static DUAL_UV_FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dual_uv.frag.spv"));
static GRADIENT_Y_VERT: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/gradient_y.vert.spv"));
static GRADIENT_Y_FRAG: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/gradient_y.frag.spv"));
static ACTOR_LIT_VERT: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/actor_lit.vert.spv"));
static ACTOR_LIT_FRAG: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/actor_lit.frag.spv"));
static PAL5_NORMAL_LIT_VERT: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal5_normal_lit.vert.spv"));
static PAL5_NORMAL_LIT_FRAG: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal5_normal_lit.frag.spv"));
static PAL5_PRELIT_GLOSS_VERT: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal5_prelit_gloss.vert.spv"));
static PAL5_PRELIT_GLOSS_FRAG: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal5_prelit_gloss.frag.spv"));
static PAL5_WATER_VERT: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal5_water.vert.spv"));
static PAL5_WATER_FRAG: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal5_water.frag.spv"));
static TERRAIN_SPLAT_VERT: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/terrain_splat.vert.spv"));
static TERRAIN_SPLAT_FRAG: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/terrain_splat.frag.spv"));
static GRASS_VERT: &'static [u8] = include_bytes!(concat!(env!("OUT_DIR"), "/grass.vert.spv"));
static GRASS_FRAG: &'static [u8] = include_bytes!(concat!(env!("OUT_DIR"), "/grass.frag.spv"));
static PAL3_ACTOR_VERT: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal3_actor.vert.spv"));
static PAL3_ACTOR_FRAG: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal3_actor.frag.spv"));
static PAL3_GEOM_VERT: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal3_geom.vert.spv"));
static PAL3_GEOM_FRAG: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal3_geom.frag.spv"));
static PAL3_PROP_VERT: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal3_prop.vert.spv"));
static PAL3_PROP_FRAG: &'static [u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal3_prop.frag.spv"));
static PAL3_QUAD_VERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal3_quad.vert.spv"));
static PAL3_QUAD_FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pal3_quad.frag.spv"));
static PAL3_PARTICLE_FRAG: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal3_particle.frag.spv"));
static PAL5_PRELIT_LIT_FRAG: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pal5_prelit_lit.frag.spv"));

fn get_shader_proram_data(shader: ShaderProgram) -> ShaderProgramData {
    match shader {
        ShaderProgram::Pal5PrelitLit => ShaderProgramData::new(
            "pal5_prelit_lit",
            include_bytes!(concat!(env!("OUT_DIR"), "/pal5_prelit_lit.vert.spv")),
            PAL5_PRELIT_LIT_FRAG,
            VertexComponents::POSITION
                | VertexComponents::NORMAL
                | VertexComponents::DIFFUSE_ARGB
                | VertexComponents::TEXCOORD,
        ),
        ShaderProgram::Pal3Particle => ShaderProgramData::new(
            "pal3_particle",
            PAL3_QUAD_VERT,
            PAL3_PARTICLE_FRAG,
            VertexComponents::POSITION
                | VertexComponents::DIFFUSE_ARGB
                | VertexComponents::TEXCOORD,
        ),
        ShaderProgram::Pal3Quad => ShaderProgramData::new(
            "pal3_quad",
            PAL3_QUAD_VERT,
            PAL3_QUAD_FRAG,
            VertexComponents::POSITION
                | VertexComponents::DIFFUSE_ARGB
                | VertexComponents::TEXCOORD,
        ),
        ShaderProgram::TexturedNoLight => ShaderProgramData::new(
            "simple_shader",
            SIMPLE_TRIANGLE_VERT,
            SIMPLE_TRIANGLE_FRAG,
            VertexComponents::POSITION | VertexComponents::TEXCOORD,
        ),
        ShaderProgram::Pal3aShadow => ShaderProgramData::new(
            "pal3a_shadow",
            SIMPLE_TRIANGLE_VERT,
            SIMPLE_TRIANGLE_FRAG,
            VertexComponents::POSITION | VertexComponents::TEXCOORD,
        ),
        ShaderProgram::Pal3SceneSprite => ShaderProgramData::new(
            "pal3_scene_sprite",
            SIMPLE_TRIANGLE_VERT,
            SIMPLE_TRIANGLE_FRAG,
            VertexComponents::POSITION | VertexComponents::TEXCOORD,
        ),
        ShaderProgram::Pal3Lightmap => ShaderProgramData::new(
            "pal3_lightmap",
            include_bytes!(concat!(env!("OUT_DIR"), "/pal3_lightmap.vert.spv")),
            include_bytes!(concat!(env!("OUT_DIR"), "/pal3_lightmap.frag.spv")),
            VertexComponents::POSITION
                | VertexComponents::NORMAL
                | VertexComponents::TEXCOORD
                | VertexComponents::TEXCOORD2,
        ),
        ShaderProgram::TexturedLightmap => ShaderProgramData::new(
            "lightmap_texture",
            LIGHTMAP_TEXTURE_VERT,
            LIGHTMAP_TEXTURE_FRAG,
            VertexComponents::POSITION | VertexComponents::TEXCOORD | VertexComponents::TEXCOORD2,
        ),
        ShaderProgram::TexturedDualUv => ShaderProgramData::new(
            "dual_uv",
            DUAL_UV_VERT,
            DUAL_UV_FRAG,
            VertexComponents::POSITION
                | VertexComponents::NORMAL
                | VertexComponents::TEXCOORD
                | VertexComponents::TEXCOORD2,
        ),
        ShaderProgram::GradientY => ShaderProgramData::new(
            "gradient_y",
            GRADIENT_Y_VERT,
            GRADIENT_Y_FRAG,
            // Keep the texcoord input slot so the buffer stride matches
            // the floor/wall DFFs (which always ship UV0). The shader
            // itself ignores `inTexCoord`.
            VertexComponents::POSITION | VertexComponents::TEXCOORD,
        ),
        ShaderProgram::TexturedDynamicLit
        | ShaderProgram::StaticVertexGloss
        | ShaderProgram::Pal5SkinLit => ShaderProgramData::new(
            "actor_lit",
            ACTOR_LIT_VERT,
            ACTOR_LIT_FRAG,
            VertexComponents::POSITION | VertexComponents::NORMAL | VertexComponents::TEXCOORD,
        ),
        ShaderProgram::Pal5PrelitGloss => ShaderProgramData::new(
            "pal5_prelit_gloss",
            PAL5_PRELIT_GLOSS_VERT,
            PAL5_PRELIT_GLOSS_FRAG,
            VertexComponents::POSITION
                | VertexComponents::NORMAL
                | VertexComponents::TEXCOORD
                | VertexComponents::DIFFUSE_ARGB,
        ),
        ShaderProgram::Pal5NormalLit
        | ShaderProgram::Pal5SkinNormalLit
        | ShaderProgram::Pal5RigidNormalLit => ShaderProgramData::new(
            "pal5_normal_lit",
            PAL5_NORMAL_LIT_VERT,
            PAL5_NORMAL_LIT_FRAG,
            VertexComponents::POSITION
                | VertexComponents::NORMAL
                | VertexComponents::TANGENT
                | VertexComponents::TEXCOORD,
        ),
        ShaderProgram::Pal5Water => ShaderProgramData::new(
            "pal5_water",
            PAL5_WATER_VERT,
            PAL5_WATER_FRAG,
            VertexComponents::POSITION
                | VertexComponents::TEXCOORD
                | VertexComponents::DIFFUSE_ARGB,
        ),
        ShaderProgram::TerrainSplat => ShaderProgramData::new(
            "terrain_splat",
            TERRAIN_SPLAT_VERT,
            TERRAIN_SPLAT_FRAG,
            VertexComponents::POSITION
                | VertexComponents::NORMAL
                | VertexComponents::TEXCOORD
                | VertexComponents::DIFFUSE_ARGB,
        ),
        ShaderProgram::GrassWind => ShaderProgramData::new(
            "grass",
            GRASS_VERT,
            GRASS_FRAG,
            VertexComponents::POSITION | VertexComponents::TEXCOORD | VertexComponents::TEXCOORD2,
        ),
        ShaderProgram::Pal3Actor => ShaderProgramData::new(
            "pal3_actor",
            PAL3_ACTOR_VERT,
            PAL3_ACTOR_FRAG,
            VertexComponents::POSITION | VertexComponents::NORMAL | VertexComponents::TEXCOORD,
        ),
        ShaderProgram::Pal3Geom => ShaderProgramData::new(
            "pal3_geom",
            PAL3_GEOM_VERT,
            PAL3_GEOM_FRAG,
            VertexComponents::POSITION
                | VertexComponents::NORMAL
                | VertexComponents::TEXCOORD
                | VertexComponents::DIFFUSE_ARGB,
        ),
        ShaderProgram::Pal3Prop => ShaderProgramData::new(
            "pal3_prop",
            PAL3_PROP_VERT,
            PAL3_PROP_FRAG,
            VertexComponents::POSITION | VertexComponents::NORMAL | VertexComponents::TEXCOORD,
        ),
    }
}

// fog: world-geometry shaders now read PerFrameUbo fog fields; bump to force SPIR-V relink.
