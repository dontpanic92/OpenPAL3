use super::device::Device;
use crate::rendering::vertex_buffer::{VertexComponents, VertexComponentsLayout};
use crate::rendering::{ProgramDesc, ProgramSpec, ProgramSupport, Shader, VulkanProgramArtifacts};
use ash::vk;
use std::cell::OnceCell;
use std::error::Error;
use std::rc::Rc;

pub struct VulkanShader {
    device: Rc<Device>,
    vertex_component_layout: VertexComponentsLayout,
    vert_shader: vk::ShaderModule,
    weighted_vert: Option<&'static [u8]>,
    weighted_module: OnceCell<vk::ShaderModule>,
    frag_shader: vk::ShaderModule,
    name: String,
    vert_spec_ids: Vec<u32>,
    frag_spec_ids: Vec<u32>,
}

/// Collect the `SpecId` decoration values (specialization constant IDs as
/// seen by `VkSpecializationInfo::mapEntries`) declared by a SPIR-V module.
fn spirv_spec_constant_ids(code: &[u8]) -> Vec<u32> {
    const OP_DECORATE: u16 = 71;
    const DECORATION_SPEC_ID: u32 = 1;
    let mut ids = Vec::new();
    if code.len() % 4 != 0 {
        return ids;
    }
    let words: Vec<u32> = code
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    let mut i = 5; // SPIR-V header: magic, version, generator, bound, schema
    while i < words.len() {
        let word0 = words[i];
        let wc = (word0 >> 16) as usize;
        let op = (word0 & 0xFFFF) as u16;
        if wc == 0 || i + wc > words.len() {
            break;
        }
        // OpDecorate <target> <decoration> [operands...]
        if op == OP_DECORATE && wc >= 4 && words[i + 2] == DECORATION_SPEC_ID {
            ids.push(words[i + 3]);
        }
        i += wc;
    }
    ids.sort_unstable();
    ids.dedup();
    ids
}

impl Shader for VulkanShader {
    fn name(&self) -> &str {
        &self.name
    }
}

impl VulkanShader {
    pub(super) fn program_support(desc: &ProgramDesc) -> ProgramSupport {
        if Self::artifacts(desc).is_some() {
            ProgramSupport::Native
        } else {
            ProgramSupport::Unsupported
        }
    }

    fn artifacts(
        desc: &ProgramDesc,
    ) -> Option<(&'static [u8], &'static [u8], Option<&'static [u8]>)> {
        match desc.vulkan {
            VulkanProgramArtifacts::Spirv { vert, frag } => Some((vert, frag, None)),
            VulkanProgramArtifacts::SpirvWithWeightedSkin {
                vert,
                frag,
                weighted_vert,
            } => Some((vert, frag, Some(weighted_vert))),
            VulkanProgramArtifacts::Unsupported => None,
        }
    }

    pub fn from_desc(desc: &ProgramDesc, device: Rc<Device>) -> Result<Self, Box<dyn Error>> {
        let Some((vert, frag, weighted)) = Self::artifacts(desc) else {
            return Err(format!("program '{}' has no Vulkan SPIR-V artifacts", desc.id).into());
        };
        if let Some(weighted) = weighted {
            Self::validate_spirv_header(weighted)?;
        }
        let mut shader = Self::from_parts(desc.id, vert, frag, desc.vertex_components, device)?;
        shader.weighted_vert = weighted;
        if let Some(weighted_vert) = weighted {
            shader
                .vert_spec_ids
                .extend(spirv_spec_constant_ids(weighted_vert));
            shader.vert_spec_ids.sort_unstable();
            shader.vert_spec_ids.dedup();
        }
        Ok(shader)
    }

    pub fn from_spec(spec: ProgramSpec, device: Rc<Device>) -> Result<Self, Box<dyn Error>> {
        Self::from_desc(spec.desc(), device)
    }

    fn from_parts(
        name: &str,
        vert_src: &[u8],
        frag_src: &[u8],
        components: VertexComponents,
        device: Rc<Device>,
    ) -> Result<Self, Box<dyn Error>> {
        let vert_shader = Self::create_shader_module_from_memory(&device, vert_src)?;
        let frag_shader = match Self::create_shader_module_from_memory(&device, frag_src) {
            Ok(shader) => shader,
            Err(error) => {
                device.destroy_shader_module(vert_shader);
                return Err(error);
            }
        };
        log::debug!(
            "[PIPE] shader '{}' vert={:?} frag={:?}",
            name,
            vert_shader,
            frag_shader
        );

        Ok(Self {
            device,
            vertex_component_layout: VertexComponentsLayout::from_components(components),
            vert_shader,
            weighted_vert: None,
            weighted_module: OnceCell::new(),
            frag_shader,
            name: name.to_owned(),
            vert_spec_ids: spirv_spec_constant_ids(vert_src),
            frag_spec_ids: spirv_spec_constant_ids(frag_src),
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

    /// Specialization constant IDs actually declared by the vertex module.
    pub fn vert_spec_constant_ids(&self) -> &[u32] {
        &self.vert_spec_ids
    }

    /// Specialization constant IDs actually declared by the fragment module.
    pub fn frag_spec_constant_ids(&self) -> &[u32] {
        &self.frag_spec_ids
    }

    pub fn vk_vert_shader_module(&self) -> vk::ShaderModule {
        self.vert_shader
    }

    pub(super) fn weighted_vertex_module(&self) -> ash::prelude::VkResult<vk::ShaderModule> {
        if let Some(&module) = self.weighted_module.get() {
            return Ok(module);
        }
        let artifact = self
            .weighted_vert
            .ok_or(vk::Result::ERROR_INITIALIZATION_FAILED)?;
        let module =
            Self::create_shader_module_from_memory(&self.device, artifact).map_err(|error| {
                log::error!("create weighted skin vertex shader module: {error}");
                error
                    .downcast_ref::<vk::Result>()
                    .copied()
                    .unwrap_or(vk::Result::ERROR_INITIALIZATION_FAILED)
            })?;
        let _ = self.weighted_module.set(module);
        Ok(module)
    }

    pub fn vk_frag_shader_module(&self) -> vk::ShaderModule {
        self.frag_shader
    }

    fn validate_spirv_header(code: &[u8]) -> Result<(), Box<dyn Error>> {
        if code.len() < 20 || code.len() % 4 != 0 || !code.starts_with(&[3, 2, 35, 7]) {
            return Err("invalid SPIR-V header or length".into());
        }
        Ok(())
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
        Self::validate_spirv_header(code)?;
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
        if let Some(module) = self.weighted_module.take() {
            self.device.destroy_shader_module(module);
        }
        self.device.destroy_shader_module(self.vert_shader);
        self.device.destroy_shader_module(self.frag_shader);
    }
}
