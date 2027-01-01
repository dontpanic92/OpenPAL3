use imgui::TextureId;

use super::imgui::ImguiRenderer;
use super::shader_cache::VulkanShaderCache;
use super::texture::VulkanTextureStore;
use super::{
    adhoc_command_runner::AdhocCommandRunner, descriptor_managers::DescriptorManager,
    device::Device, material::VulkanMaterial, render_object::VulkanRenderObject,
    texture::VulkanTexture, uniform_buffers::DynamicUniformBufferManager,
};
use crate::rendering::VideoPlayer;
use crate::rendering::{
    MaterialDef, MaterialKey, MaterialParams, RenderObjectHandle, RenderingComponent, Texture,
    VertexBuffer, factory::ComponentFactory, texture::TextureDef,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Bit-pattern view of [`MaterialParams`] so it can be a `HashMap` key.
/// Two materials with identical floats hash equal; `+0.0`/`-0.0` and NaN
/// patterns are *not* normalized (this is the desired behavior — we only
/// care about exact equality).
#[derive(Hash, Eq, PartialEq, Clone, Copy)]
struct MaterialParamsBits {
    tint: [u32; 4],
    ambient: [u32; 4],
    ambient_override: Option<[u32; 3]>,
    two_pass_alpha_split: Option<u8>,
    strict_alpha_coverage: Option<u8>,
    shared_clip_depth_write: bool,
    emissive: [u32; 4],
    light_positions: [[u32; 4]; 2],
    light_colors: [[u32; 4]; 2],
    light_ambient: [[u32; 4]; 2],
    light_attenuation: [[u32; 4]; 2],
    custom_diffuse: [u32; 4],
    light_sample_point: Option<[u32; 3]>,
    uses_vertex_color: bool,
    custom_opacity: Option<u32>,
    alpha_ref: u32,
    intensity: u32,
    ambient_floor: u32,
    uv_scale: [u32; 2],
    uv_offset: [u32; 2],
    fog_exempt: bool,
    after_water: bool,
    render_last: bool,
    visibility_background: bool,
    casts_shadow: bool,
    shadow_alpha_ref: u32,
}

impl From<&MaterialParams> for MaterialParamsBits {
    fn from(p: &MaterialParams) -> Self {
        let MaterialParams {
            tint,
            ambient,
            ambient_override,
            two_pass_alpha_split,
            strict_alpha_coverage,
            shared_clip_depth_write,
            emissive,
            light_positions,
            light_colors,
            light_ambient,
            light_attenuation,
            custom_diffuse,
            light_sample_point,
            uses_vertex_color,
            custom_opacity,
            alpha_ref,
            intensity,
            ambient_floor,
            uv_scale,
            uv_offset,
            fog_exempt,
            after_water,
            render_last,
            visibility_background,
            casts_shadow,
            shadow_alpha_ref,
        } = *p;
        Self {
            tint: tint.map(f32::to_bits),
            ambient: ambient.map(f32::to_bits),
            ambient_override: ambient_override.map(|rgb| rgb.map(f32::to_bits)),
            two_pass_alpha_split,
            strict_alpha_coverage,
            shared_clip_depth_write,
            emissive: emissive.map(f32::to_bits),
            light_positions: light_positions.map(|pos| pos.map(f32::to_bits)),
            light_colors: light_colors.map(|c| c.map(f32::to_bits)),
            light_ambient: light_ambient.map(|c| c.map(f32::to_bits)),
            light_attenuation: light_attenuation.map(|a| a.map(f32::to_bits)),
            custom_diffuse: custom_diffuse.map(f32::to_bits),
            light_sample_point: light_sample_point.map(|pos| pos.map(f32::to_bits)),
            uses_vertex_color,
            custom_opacity: custom_opacity.map(f32::to_bits),
            alpha_ref: alpha_ref.to_bits(),
            intensity: intensity.to_bits(),
            ambient_floor: ambient_floor.to_bits(),
            uv_scale: uv_scale.map(f32::to_bits),
            uv_offset: uv_offset.map(f32::to_bits),
            fog_exempt,
            after_water,
            render_last,
            visibility_background,
            casts_shadow,
            shadow_alpha_ref: shadow_alpha_ref.to_bits(),
        }
    }
}

#[cfg(test)]
#[path = "factory_tests.rs"]
mod tests;

#[derive(Hash, Eq, PartialEq, Clone)]
struct MaterialIdentity {
    key: MaterialKey,
    texture_names: Vec<String>,
    samplers: Vec<crate::rendering::SamplerDef>,
    stage_zero_addressing: crate::rendering::StageZeroAddressing,
    texture_animation: Option<(usize, u32, Vec<String>)>,
    params: MaterialParamsBits,
    /// When `Some`, this material was explicitly opted out of cache
    /// de-duplication via `MaterialDef::make_unique`. The nonce is part
    /// of the hash key so two `make_unique`'d materials always resolve
    /// to different `VulkanMaterial` instances even when their other
    /// fields are identical.
    unique_nonce: Option<u64>,
}

impl MaterialIdentity {
    fn from(def: &MaterialDef) -> Self {
        Self {
            key: def.key(),
            texture_names: def
                .textures()
                .iter()
                .map(|t| t.cache_key().to_string())
                .collect(),
            samplers: def.samplers().to_vec(),
            stage_zero_addressing: def.stage_zero_addressing(),
            texture_animation: def.texture_animation().map(|animation| {
                (
                    animation.slot,
                    animation.frame_ms.get(),
                    animation
                        .frames
                        .iter()
                        .map(|texture| texture.cache_key().to_string())
                        .collect(),
                )
            }),
            params: MaterialParamsBits::from(def.params()),
            unique_nonce: def.unique_nonce(),
        }
    }
}

pub struct VulkanComponentFactory {
    // Field drop order is significant: GPU objects allocated from `allocator`
    // and command-pool users must drop before `allocator`, `device`, and
    // `instance` so a factory retained past its parent renderer shuts down
    // cleanly.
    material_cache: RefCell<HashMap<MaterialIdentity, Rc<VulkanMaterial>>>,
    texture_store: RefCell<VulkanTextureStore>,
    shader_cache: Rc<VulkanShaderCache>,
    imgui: Option<Rc<RefCell<ImguiRenderer>>>,
    descriptor_manager: Rc<DescriptorManager>,
    dub_manager: Arc<DynamicUniformBufferManager>,
    command_runner: Rc<AdhocCommandRunner>,
    allocator: Rc<vk_mem::Allocator>,
    device: Rc<Device>,
    physical_device: ash::vk::PhysicalDevice,
    instance: Rc<super::instance::Instance>,
}

impl ComponentFactory for VulkanComponentFactory {
    fn begin_upload_batch(&self) {
        if let Err(err) = self.command_runner.begin_batch() {
            log::warn!("VulkanComponentFactory: begin_upload_batch failed: {err:?}");
        }
    }

    fn end_upload_batch(&self) {
        if let Err(err) = self.command_runner.end_batch() {
            log::warn!("VulkanComponentFactory: end_upload_batch failed: {err:?}");
        }
    }

    fn program_support(
        &self,
        desc: &crate::rendering::ProgramDesc,
    ) -> crate::rendering::ProgramSupport {
        super::shader::VulkanShader::program_support(desc)
    }

    fn try_prepare_program(
        &self,
        spec: crate::rendering::ProgramSpec,
    ) -> Result<crate::rendering::ProgramSupport, crate::rendering::ProgramError> {
        self.shader_cache.try_get_or_create(spec)?;
        Ok(crate::rendering::ProgramSupport::Native)
    }

    fn supports_alpha_override(&self, material: &MaterialDef) -> bool {
        material.program_spec().supports_actor_alpha_tint()
    }

    fn supports_custom_material_params(&self) -> bool {
        true
    }

    fn supports_color_override(&self, material: &MaterialDef) -> bool {
        VulkanMaterial::supports_color_override(
            material.program_spec(),
            material.blend(),
            material.params(),
        )
    }

    fn supports_camera_clip(&self) -> bool {
        true
    }

    fn create_texture(&self, texture_def: &TextureDef) -> Box<dyn Texture> {
        Box::new(
            VulkanTexture::new(
                texture_def,
                &self.device,
                &self.allocator,
                &self.command_runner,
            )
            .unwrap(),
        )
    }

    fn create_imgui_texture(
        &self,
        buffer: &[u8],
        row_length: u32,
        width: u32,
        height: u32,
        texture_id: Option<TextureId>,
    ) -> (Box<dyn Texture>, TextureId) {
        let texture = VulkanTexture::from_buffer(
            buffer,
            row_length,
            width,
            height,
            &self.device,
            &self.allocator,
            &self.command_runner,
        )
        .unwrap();

        let descriptor_set = self
            .descriptor_manager
            .create_texture_descriptor_set(&texture);

        let texture_id = self
            .imgui
            .as_ref()
            .expect("imgui renderer unavailable in headless component factory")
            .borrow_mut()
            .upsert_texture(texture_id, descriptor_set);
        (Box::new(texture), texture_id)
    }

    fn remove_imgui_texture(&self, texture_id: Option<TextureId>) {
        if let Some(imgui) = self.imgui.as_ref() {
            imgui.borrow_mut().remove_texture(texture_id);
        }
    }

    fn create_render_object(
        &self,
        vertices: VertexBuffer,
        indices: Vec<u32>,
        material_def: &MaterialDef,
        host_dynamic: bool,
    ) -> RenderObjectHandle {
        let material = self.get_or_create_material(material_def);
        let vro = VulkanRenderObject::new(
            vertices,
            indices,
            material,
            host_dynamic,
            &self.allocator,
            &self.command_runner,
            &self.dub_manager,
            &self.descriptor_manager,
        )
        .unwrap();
        let vro = if let Some(follow_up) = material_def.follow_up() {
            vro.with_follow_up(
                self.get_or_create_material(follow_up),
                material_def.follow_up_requires_translucency(),
            )
            .expect("allocate ordered material pass")
        } else {
            vro
        };
        RenderObjectHandle::from_vulkan(Rc::new(vro))
    }

    fn create_rendering_component(&self, objects: Vec<RenderObjectHandle>) -> RenderingComponent {
        let mut component = RenderingComponent::new();
        for o in objects {
            component.push_render_object(o);
        }

        component
    }

    fn create_video_player(&self) -> Box<VideoPlayer> {
        Box::new(VideoPlayer::new())
    }

    fn supports_preview_targets(&self) -> bool {
        self.imgui.is_some()
    }

    fn try_create_preview_target(
        &self,
        width: u32,
        height: u32,
    ) -> Result<Box<dyn crate::rendering::RenderTarget>, crate::rendering::RenderTargetError> {
        use crate::rendering::RenderTargetError;
        if !self.supports_preview_targets() {
            return Err(RenderTargetError::Unsupported);
        }
        super::render_target::check_extent(&self.instance, self.physical_device, width, height)?;
        self.try_create_render_target(width, height, true)
            .map(|target| Box::new(target) as _)
            .map_err(|error| RenderTargetError::backend("allocate preview target", error))
    }
}

impl VulkanComponentFactory {
    pub(super) fn try_create_render_target(
        &self,
        width: u32,
        height: u32,
        preview: bool,
    ) -> Result<super::render_target::VulkanRenderTarget, Box<dyn std::error::Error>> {
        super::render_target::VulkanRenderTarget::new(
            width,
            height,
            &self.instance,
            self.physical_device,
            self.device.clone(),
            self.allocator.clone(),
            self.descriptor_manager.clone(),
            self.dub_manager.clone(),
            self.command_runner.clone(),
            if preview { self.imgui.clone() } else { None },
        )
    }

    pub fn new(
        instance: Rc<super::instance::Instance>,
        physical_device: ash::vk::PhysicalDevice,
        device: Rc<Device>,
        allocator: &Rc<vk_mem::Allocator>,
        descriptor_manager: &Rc<DescriptorManager>,
        dub_manager: &Arc<DynamicUniformBufferManager>,
        command_runner: &Rc<AdhocCommandRunner>,
        imgui: Rc<RefCell<ImguiRenderer>>,
    ) -> Self {
        Self::new_inner(
            instance,
            physical_device,
            device,
            allocator,
            descriptor_manager,
            dub_manager,
            command_runner,
            Some(imgui),
        )
    }

    pub(super) fn new_headless(
        instance: Rc<super::instance::Instance>,
        physical_device: ash::vk::PhysicalDevice,
        device: Rc<Device>,
        allocator: &Rc<vk_mem::Allocator>,
        descriptor_manager: &Rc<DescriptorManager>,
        dub_manager: &Arc<DynamicUniformBufferManager>,
        command_runner: &Rc<AdhocCommandRunner>,
    ) -> Self {
        Self::new_inner(
            instance,
            physical_device,
            device,
            allocator,
            descriptor_manager,
            dub_manager,
            command_runner,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_inner(
        instance: Rc<super::instance::Instance>,
        physical_device: ash::vk::PhysicalDevice,
        device: Rc<Device>,
        allocator: &Rc<vk_mem::Allocator>,
        descriptor_manager: &Rc<DescriptorManager>,
        dub_manager: &Arc<DynamicUniformBufferManager>,
        command_runner: &Rc<AdhocCommandRunner>,
        imgui: Option<Rc<RefCell<ImguiRenderer>>>,
    ) -> Self {
        let shader_cache = Rc::new(VulkanShaderCache::new(device.clone()));
        Self {
            instance,
            physical_device,
            device,
            allocator: allocator.clone(),
            descriptor_manager: descriptor_manager.clone(),
            dub_manager: dub_manager.clone(),
            command_runner: command_runner.clone(),
            texture_store: RefCell::new(VulkanTextureStore::new()),
            shader_cache,
            material_cache: RefCell::new(HashMap::new()),
            imgui,
        }
    }

    pub(super) fn get_or_create_material(&self, def: &MaterialDef) -> Rc<VulkanMaterial> {
        // Always validate the full ProgramDesc against the device-local shader
        // cache BEFORE consulting `material_cache`, since `MaterialIdentity`
        // keys only on `ProgramKey` and would otherwise mask conflicting
        // descriptors registered under the same key.
        let _ = self.shader_cache.get_or_create(def.program_spec());

        let identity = MaterialIdentity::from(def);
        if let Some(existing) = self.material_cache.borrow().get(&identity) {
            return existing.clone();
        }

        let material = {
            let mut texture_store = self.texture_store.borrow_mut();
            Rc::new(VulkanMaterial::new(
                def,
                &self.device,
                &self.allocator,
                &self.command_runner,
                &mut texture_store,
                &self.shader_cache,
                &self.descriptor_manager,
            ))
        };
        self.material_cache
            .borrow_mut()
            .insert(identity, material.clone());
        material
    }

    pub fn as_component_factory(self: &Rc<Self>) -> Rc<dyn ComponentFactory> {
        self.clone()
    }

    pub fn _create_vulkan_texture(&self, texture_def: &TextureDef) -> Rc<VulkanTexture> {
        self.texture_store
            .borrow_mut()
            .get_or_update(texture_def.cache_key(), || {
                VulkanTexture::new(
                    texture_def,
                    &self.device,
                    &self.allocator,
                    &self.command_runner,
                )
                .unwrap()
            })
    }
}
