//! Lazily-allocated 512×512 planar reflection pass for PAL5 `waterX2` planes.
//!
//! Renders opaque and cutout geometry from a camera mirrored across the water
//! plane (`y = water_y`) into a `SHADER_READ_ONLY_OPTIMAL` color target bound
//! at `set = 0, binding = 2` (`waterReflectionMap`). Only allocated when a
//! scene actually draws a `ShaderProgram::Pal5Water` object, so non-water
//! scenes and other games pay zero memory and zero GPU cost.

use std::rc::Rc;

use ash::vk;

use crate::math::{Mat44, Transform, Vec3};
use crate::scene::Camera;

use super::buffer::{Buffer, BufferType};
use super::descriptor_managers::DescriptorManager;
use super::device::Device;
use super::image::Image;
use super::image_view::ImageView;
use super::instance::Instance;
use super::render_pass::RenderPass;
use super::shadow_map::ShadowMap;
use super::uniform_buffers::PerFrameUniformBuffer;

pub const WATER_REFLECTION_SIZE: u32 = 512;

pub(super) struct WaterReflectionPass {
    device: Rc<Device>,
    render_pass: RenderPass,
    _color_images: Vec<Image>,
    color_views: Vec<ImageView>,
    _depth_images: Vec<Image>,
    _depth_views: Vec<ImageView>,
    framebuffers: Vec<vk::Framebuffer>,
    sampler: vk::Sampler,
    uniform_buffers: Vec<Buffer>,
    descriptor_sets: Vec<vk::DescriptorSet>,
    descriptor_manager: Rc<DescriptorManager>,
}

impl WaterReflectionPass {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: Rc<Device>,
        allocator: &Rc<vk_mem::Allocator>,
        descriptor_manager: Rc<DescriptorManager>,
        shadow_map: &ShadowMap,
        color_format: vk::Format,
        depth_format: vk::Format,
        image_count: usize,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let render_pass = RenderPass::new_offscreen(device.clone(), color_format, depth_format);

        let mut color_images = Vec::with_capacity(image_count);
        let mut color_views = Vec::with_capacity(image_count);
        let mut depth_images = Vec::with_capacity(image_count);
        let mut depth_views = Vec::with_capacity(image_count);
        let mut framebuffers = Vec::with_capacity(image_count);
        let mut uniform_buffers = Vec::with_capacity(image_count);

        for _ in 0..image_count {
            let color_img = Image::new_color_attachment_image_with(
                allocator,
                WATER_REFLECTION_SIZE,
                WATER_REFLECTION_SIZE,
                color_format,
                vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
            )?;
            let color_view = ImageView::new_color_image_view(
                device.clone(),
                color_img.vk_image(),
                color_format,
                1,
            )?;
            let depth_img = Image::new_depth_image(
                &instance.vk_instance(),
                physical_device,
                allocator,
                WATER_REFLECTION_SIZE,
                WATER_REFLECTION_SIZE,
            )?;
            let depth_view = ImageView::new_depth_image_view(
                device.clone(),
                depth_img.vk_image(),
                depth_img.vk_format(),
            )?;

            let attachments = [color_view.vk_image_view(), depth_view.vk_image_view()];
            let fb_info = vk::FramebufferCreateInfo::default()
                .render_pass(render_pass.vk_render_pass())
                .attachments(&attachments)
                .width(WATER_REFLECTION_SIZE)
                .height(WATER_REFLECTION_SIZE)
                .layers(1);
            let fb = device.create_framebuffer(&fb_info)?;

            let ubo = Buffer::new_dynamic_buffer(
                allocator,
                BufferType::Uniform,
                std::mem::size_of::<PerFrameUniformBuffer>(),
                1,
            )?;

            color_images.push(color_img);
            color_views.push(color_view);
            depth_images.push(depth_img);
            depth_views.push(depth_view);
            framebuffers.push(fb);
            uniform_buffers.push(ubo);
        }

        let sampler_info = vk::SamplerCreateInfo::default()
            .mag_filter(vk::Filter::LINEAR)
            .min_filter(vk::Filter::LINEAR)
            .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .mipmap_mode(vk::SamplerMipmapMode::LINEAR);
        let sampler = device.create_sampler(&sampler_info)?;

        let descriptor_sets =
            descriptor_manager.allocate_per_frame_descriptor_sets(&uniform_buffers)?;
        descriptor_manager.write_shadow_map_binding(
            &descriptor_sets,
            shadow_map.image_view(),
            shadow_map.sampler(),
        );

        Ok(Self {
            device,
            render_pass,
            _color_images: color_images,
            color_views,
            _depth_images: depth_images,
            _depth_views: depth_views,
            framebuffers,
            sampler,
            uniform_buffers,
            descriptor_sets,
            descriptor_manager,
        })
    }

    pub(super) fn render_pass(&self) -> vk::RenderPass {
        self.render_pass.vk_render_pass()
    }

    pub(super) fn framebuffer(&self, image_index: usize) -> vk::Framebuffer {
        self.framebuffers[image_index]
    }

    pub(super) fn color_view(&self, image_index: usize) -> vk::ImageView {
        self.color_views[image_index].vk_image_view()
    }

    pub(super) fn sampler(&self) -> vk::Sampler {
        self.sampler
    }

    pub(super) fn per_frame_descriptor_set(&self, image_index: usize) -> vk::DescriptorSet {
        self.descriptor_sets[image_index]
    }

    pub(super) fn update_ubo(&mut self, image_index: usize, ubo: &PerFrameUniformBuffer) {
        self.uniform_buffers[image_index].copy_memory_from(std::slice::from_ref(ubo));
    }
}

impl Drop for WaterReflectionPass {
    fn drop(&mut self) {
        self.descriptor_manager
            .free_per_frame_descriptor_sets(&self.descriptor_sets);
        self.device.destroy_sampler(self.sampler);
        for &fb in &self.framebuffers {
            self.device.destroy_framebuffer(fb);
        }
    }
}

/// Build the mirrored view matrix for a horizontal water plane at `y = water_y`.
/// Reflecting eye and look-at vertically while keeping `up = +Y` preserves
/// right-handed triangle winding so backface culling works identically.
pub(super) fn mirrored_view_matrix(cam: &Camera, water_y: f32) -> Mat44 {
    let eye = cam.transform().position();
    let m = cam.transform().matrix();
    let fwd = Vec3::new(-m[0][2], -m[1][2], -m[2][2]);
    let refl_eye = Vec3::new(eye.x, 2.0 * water_y - eye.y, eye.z);
    let refl_target = Vec3::new(refl_eye.x + fwd.x, refl_eye.y - fwd.y, refl_eye.z + fwd.z);
    let mut refl_xform = Transform::new();
    refl_xform.set_position(&refl_eye).look_at(&refl_target);
    Mat44::inversed(refl_xform.matrix())
}
