//! PAL5-style post-process bloom ("Glow"):
//!   1. Bright-pass (`bloom_bright.frag`, matching `Shader\glow.psh`):
//!      `max(scene - threshold, 0) * (1 / (1 - threshold))` into a 512×512 target.
//!   2. Symmetric ping-pong bilinear 2×2 box blur (`bloom_blur.frag`):
//!      `blur_iterations` pairs of (+0.5 texel, -0.5 texel) passes at 512×512.
//!   3. Fullscreen composite (`bloom_composite.frag`):
//!      `scene + bloom * strength`, drawn into the swapchain before ImGui.
//!
//! Lazily allocated when a scene requests fullscreen post-processing.

use super::allocator::DeviceAllocator;
use std::ffi::CString;
use std::rc::Rc;

use ash::vk;

use crate::{
    rendering::{CustomFullscreenEffect, FullscreenHistory},
    scene::Bloom,
};

use super::descriptor_managers::DescriptorManager;
use super::device::Device;
use super::frame_history::FrameHistoryPass;
use super::image::Image;
use super::image_view::ImageView;
use super::pipeline_manager::PipelineManager;
use super::render_pass::RenderPass;

/// Square resolution of the bloom ping-pong targets (matches PAL5's 512×512).
pub const BLOOM_SIZE: u32 = 512;

static BLOOM_VERT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/bloom.vert.spv"));
static BLOOM_BRIGHT_FRAG: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/bloom_bright.frag.spv"));
static BLOOM_BLUR_FRAG: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/bloom_blur.frag.spv"));
static BLOOM_COMPOSITE_FRAG: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/bloom_composite.frag.spv"));
static SCENE_PRESENT_FRAG: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/scene_present.frag.spv"));

#[repr(C)]
#[derive(Clone, Copy)]
struct BrightPushConstants {
    threshold: [f32; 4],
    gain: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BlurPushConstants {
    uv_offset: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CompositePushConstants {
    strength: [f32; 4],
}

pub(super) enum FullscreenBlend {
    Opaque,
    Additive,
    SourceAlpha,
}

pub(super) struct BloomPass {
    device: Rc<Device>,

    // Native-mode offscreen scene target (None in Logical mode, which reuses
    // LogicalRenderPath's offscreen color images).
    pub(super) scene_pipelines: Option<PipelineManager>,
    _scene_views: Vec<ImageView>,
    scene_images: Vec<Image>,
    scene_framebuffers: Vec<vk::Framebuffer>,

    // 512×512 ping-pong targets, one pair per swapchain image so concurrent
    // in-flight frames never race on bloom targets.
    bloom_render_pass: vk::RenderPass,
    _ping_views: Vec<ImageView>,
    _ping_images: Vec<Image>,
    ping_framebuffers: Vec<vk::Framebuffer>,
    _pong_views: Vec<ImageView>,
    _pong_images: Vec<Image>,
    pong_framebuffers: Vec<vk::Framebuffer>,

    sampler: vk::Sampler,
    single_tex_layout: vk::DescriptorSetLayout,
    composite_layout: vk::DescriptorSetLayout,
    descriptor_pool: vk::DescriptorPool,
    scene_sets: Vec<vk::DescriptorSet>,
    ping_sets: Vec<vk::DescriptorSet>,
    pong_sets: Vec<vk::DescriptorSet>,
    composite_sets: Vec<vk::DescriptorSet>,

    vert_module: vk::ShaderModule,
    bright_frag_module: vk::ShaderModule,
    blur_frag_module: vk::ShaderModule,
    composite_frag_module: vk::ShaderModule,
    present_frag_module: vk::ShaderModule,

    bright_pipeline_layout: vk::PipelineLayout,
    bright_pipeline: vk::Pipeline,
    blur_pipeline_layout: vk::PipelineLayout,
    blur_pipeline: vk::Pipeline,
    composite_pipeline_layout: vk::PipelineLayout,
    composite_pipeline: vk::Pipeline,
    present_pipeline_layout: vk::PipelineLayout,
    present_pipeline: vk::Pipeline,
    composite_render_pass: vk::RenderPass,
    swapchain_extent: vk::Extent2D,
    history: Option<(Rc<()>, Option<FrameHistoryPass>)>,
    custom_effects: std::cell::RefCell<
        std::collections::HashMap<
            &'static str,
            Option<(vk::ShaderModule, vk::PipelineLayout, vk::Pipeline)>,
        >,
    >,
}

impl BloomPass {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        device: Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        descriptors: &Rc<DescriptorManager>,
        color_format: vk::Format,
        depth_format: vk::Format,
        swapchain_extent: vk::Extent2D,
        composite_render_pass: vk::RenderPass,
        external_scene_views: Option<&[ImageView]>,
        depth_image_views: &[ImageView],
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let image_count = match external_scene_views {
            Some(views) => views.len(),
            None => depth_image_views.len(),
        };

        let mut pass = Self {
            device,
            scene_pipelines: None,
            scene_images: Vec::new(),
            _scene_views: Vec::new(),
            scene_framebuffers: Vec::new(),
            bloom_render_pass: vk::RenderPass::null(),
            _ping_images: Vec::with_capacity(image_count),
            _ping_views: Vec::with_capacity(image_count),
            ping_framebuffers: Vec::with_capacity(image_count),
            _pong_images: Vec::with_capacity(image_count),
            _pong_views: Vec::with_capacity(image_count),
            pong_framebuffers: Vec::with_capacity(image_count),
            sampler: vk::Sampler::null(),
            single_tex_layout: vk::DescriptorSetLayout::null(),
            composite_layout: vk::DescriptorSetLayout::null(),
            descriptor_pool: vk::DescriptorPool::null(),
            scene_sets: Vec::new(),
            ping_sets: Vec::new(),
            pong_sets: Vec::new(),
            composite_sets: Vec::new(),
            vert_module: vk::ShaderModule::null(),
            bright_frag_module: vk::ShaderModule::null(),
            blur_frag_module: vk::ShaderModule::null(),
            composite_frag_module: vk::ShaderModule::null(),
            present_frag_module: vk::ShaderModule::null(),
            bright_pipeline_layout: vk::PipelineLayout::null(),
            bright_pipeline: vk::Pipeline::null(),
            blur_pipeline_layout: vk::PipelineLayout::null(),
            blur_pipeline: vk::Pipeline::null(),
            composite_pipeline_layout: vk::PipelineLayout::null(),
            composite_pipeline: vk::Pipeline::null(),
            present_pipeline_layout: vk::PipelineLayout::null(),
            present_pipeline: vk::Pipeline::null(),
            composite_render_pass,
            swapchain_extent,
            custom_effects: std::cell::RefCell::new(std::collections::HashMap::new()),
            history: None,
        };
        let device = &pass.device;

        // 1. Optional Native-mode offscreen scene color target.
        if external_scene_views.is_none() {
            let rp = RenderPass::new_offscreen_scene(device.clone(), color_format, depth_format)?;
            let native_render_pass = rp.vk_render_pass();
            pass.scene_pipelines = Some(PipelineManager::with_render_pass(
                device.clone(),
                descriptors,
                color_format,
                depth_format,
                swapchain_extent,
                rp,
            ));
            pass.scene_images.reserve(image_count);
            pass._scene_views.reserve(image_count);
            pass.scene_framebuffers.reserve(image_count);
            for depth_view in depth_image_views {
                let img = Image::new_color_attachment_image_with(
                    allocator,
                    swapchain_extent.width,
                    swapchain_extent.height,
                    color_format,
                    vk::ImageUsageFlags::COLOR_ATTACHMENT
                        | vk::ImageUsageFlags::SAMPLED
                        | vk::ImageUsageFlags::TRANSFER_SRC,
                )?;
                let view = ImageView::new_color_image_view(
                    device.clone(),
                    img.vk_image(),
                    color_format,
                    1,
                )?;
                let attachments = [view.vk_image_view(), depth_view.vk_image_view()];
                let fb_info = vk::FramebufferCreateInfo::default()
                    .render_pass(native_render_pass)
                    .attachments(&attachments)
                    .width(swapchain_extent.width)
                    .height(swapchain_extent.height)
                    .layers(1);
                let fb = device.create_framebuffer(&fb_info)?;
                pass.scene_images.push(img);
                pass._scene_views.push(view);
                pass.scene_framebuffers.push(fb);
            }
        }

        let active_scene_views = external_scene_views.unwrap_or(&pass._scene_views);

        // 2. 512×512 color-only render pass (CLEAR -> SHADER_READ_ONLY_OPTIMAL)
        // with explicit external dependencies so chained bloom passes sync cleanly.
        let bloom_render_pass = Self::create_bloom_render_pass(device, color_format)?;
        pass.bloom_render_pass = bloom_render_pass;

        for _ in 0..image_count {
            let (pi, pv, pf) =
                Self::create_bloom_target(device, allocator, color_format, bloom_render_pass)?;
            pass._ping_images.push(pi);
            pass._ping_views.push(pv);
            pass.ping_framebuffers.push(pf);
            let (qi, qv, qf) =
                Self::create_bloom_target(device, allocator, color_format, bloom_render_pass)?;
            pass._pong_images.push(qi);
            pass._pong_views.push(qv);
            pass.pong_framebuffers.push(qf);
        }

        // 3. Linear clamp-to-edge sampler (required for hardware 2×2 box blur).
        let sampler_info = vk::SamplerCreateInfo::default()
            .mag_filter(vk::Filter::LINEAR)
            .min_filter(vk::Filter::LINEAR)
            .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
            .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .anisotropy_enable(false)
            .unnormalized_coordinates(false);
        let sampler = device.create_sampler(&sampler_info)?;
        pass.sampler = sampler;

        // 4. Descriptor set layouts + pool + pre-written static descriptor sets.
        let single_binding = [vk::DescriptorSetLayoutBinding::default()
            .binding(0)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
        let single_tex_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&single_binding),
        )?;
        pass.single_tex_layout = single_tex_layout;

        let composite_bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(1)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
        ];
        let composite_layout = device.create_descriptor_set_layout(
            &vk::DescriptorSetLayoutCreateInfo::default().bindings(&composite_bindings),
        )?;
        pass.composite_layout = composite_layout;

        let pool_sizes = [vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .descriptor_count((image_count * 5) as u32)];
        let pool_info = vk::DescriptorPoolCreateInfo::default()
            .max_sets((image_count * 4) as u32)
            .pool_sizes(&pool_sizes);
        let descriptor_pool = device.create_descriptor_pool(&pool_info)?;
        pass.descriptor_pool = descriptor_pool;

        let single_layouts = vec![single_tex_layout; image_count];
        let composite_layouts = vec![composite_layout; image_count];
        pass.scene_sets = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(descriptor_pool)
                .set_layouts(&single_layouts),
        )?;
        pass.ping_sets = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(descriptor_pool)
                .set_layouts(&single_layouts),
        )?;
        pass.pong_sets = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(descriptor_pool)
                .set_layouts(&single_layouts),
        )?;
        pass.composite_sets = device.allocate_descriptor_sets(
            &vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(descriptor_pool)
                .set_layouts(&composite_layouts),
        )?;

        for i in 0..image_count {
            Self::write_single_sampler(
                device,
                pass.scene_sets[i],
                active_scene_views[i].vk_image_view(),
                sampler,
            );
            Self::write_single_sampler(
                device,
                pass.ping_sets[i],
                pass._ping_views[i].vk_image_view(),
                sampler,
            );
            Self::write_single_sampler(
                device,
                pass.pong_sets[i],
                pass._pong_views[i].vk_image_view(),
                sampler,
            );
            Self::write_composite_samplers(
                device,
                pass.composite_sets[i],
                active_scene_views[i].vk_image_view(),
                pass._ping_views[i].vk_image_view(),
                sampler,
            );
        }

        // 5. Shader modules + graphics pipelines.
        pass.vert_module = Self::create_shader_module(device, BLOOM_VERT)?;
        pass.bright_frag_module = Self::create_shader_module(device, BLOOM_BRIGHT_FRAG)?;
        pass.blur_frag_module = Self::create_shader_module(device, BLOOM_BLUR_FRAG)?;
        pass.composite_frag_module = Self::create_shader_module(device, BLOOM_COMPOSITE_FRAG)?;
        pass.present_frag_module = Self::create_shader_module(device, SCENE_PRESENT_FRAG)?;

        let bloom_extent = vk::Extent2D {
            width: BLOOM_SIZE,
            height: BLOOM_SIZE,
        };
        (pass.bright_pipeline_layout, pass.bright_pipeline) = Self::create_fullscreen_pipeline(
            device,
            pass.vert_module,
            pass.bright_frag_module,
            single_tex_layout,
            std::mem::size_of::<BrightPushConstants>() as u32,
            bloom_render_pass,
            bloom_extent,
            false,
        )?;
        (pass.blur_pipeline_layout, pass.blur_pipeline) = Self::create_fullscreen_pipeline(
            device,
            pass.vert_module,
            pass.blur_frag_module,
            single_tex_layout,
            std::mem::size_of::<BlurPushConstants>() as u32,
            bloom_render_pass,
            bloom_extent,
            false,
        )?;
        (pass.composite_pipeline_layout, pass.composite_pipeline) =
            Self::create_fullscreen_pipeline(
                device,
                pass.vert_module,
                pass.composite_frag_module,
                composite_layout,
                std::mem::size_of::<CompositePushConstants>() as u32,
                composite_render_pass,
                swapchain_extent,
                false,
            )?;
        (pass.present_pipeline_layout, pass.present_pipeline) = Self::create_fullscreen_pipeline(
            device,
            pass.vert_module,
            pass.present_frag_module,
            single_tex_layout,
            0,
            composite_render_pass,
            swapchain_extent,
            false,
        )?;

        Ok(pass)
    }

    pub(super) fn scene_render_pass(&self) -> vk::RenderPass {
        self.scene_pipelines
            .as_ref()
            .expect("scene_render_pass only exists in Native mode")
            .render_pass()
            .vk_render_pass()
    }

    pub(super) fn scene_image(&self, image: usize) -> vk::Image {
        self.scene_images[image].vk_image()
    }

    pub(super) fn scene_views(&self) -> &[ImageView] {
        &self._scene_views
    }

    pub(super) fn scene_framebuffer(&self, image_index: usize) -> vk::Framebuffer {
        self.scene_framebuffers[image_index]
    }

    /// Record Pass 2 (bright-pass) + Passes 3..N (ping-pong box blur).
    /// Caller must ensure the scene color image for `image_index` is in
    /// `SHADER_READ_ONLY_OPTIMAL`. On return, `ping[image_index]` holds the
    /// blurred bloom in `SHADER_READ_ONLY_OPTIMAL`.
    pub(super) fn record_bloom_passes(
        &self,
        command_buffer: vk::CommandBuffer,
        image_index: usize,
        bloom: Bloom,
    ) {
        let bloom_extent = vk::Extent2D {
            width: BLOOM_SIZE,
            height: BLOOM_SIZE,
        };
        let clear_values = [vk::ClearValue {
            color: vk::ClearColorValue {
                float32: [0.0, 0.0, 0.0, 1.0],
            },
        }];

        // Pass 2: Downsample + bright-pass (glow.psh) into ping.
        let bright_pc = BrightPushConstants {
            threshold: [
                bloom.threshold[0],
                bloom.threshold[1],
                bloom.threshold[2],
                0.0,
            ],
            gain: [
                1.0 / (1.0 - bloom.threshold[0]).max(1e-4),
                1.0 / (1.0 - bloom.threshold[1]).max(1e-4),
                1.0 / (1.0 - bloom.threshold[2]).max(1e-4),
                1.0,
            ],
        };
        self.run_bloom_subpass(
            command_buffer,
            self.ping_framebuffers[image_index],
            bloom_extent,
            &clear_values,
            self.bright_pipeline,
            self.bright_pipeline_layout,
            self.scene_sets[image_index],
            as_bytes(&bright_pc),
        );

        // Passes 3..N: Symmetric ping-pong bilinear 2×2 box blur.
        let half_texel = 0.5 / BLOOM_SIZE as f32;
        let odd_pc = BlurPushConstants {
            uv_offset: [half_texel, half_texel],
        };
        let even_pc = BlurPushConstants {
            uv_offset: [-half_texel, -half_texel],
        };
        let iters = bloom.blur_iterations.clamp(1, 8);
        for _ in 0..iters {
            self.run_bloom_subpass(
                command_buffer,
                self.pong_framebuffers[image_index],
                bloom_extent,
                &clear_values,
                self.blur_pipeline,
                self.blur_pipeline_layout,
                self.ping_sets[image_index],
                as_bytes(&odd_pc),
            );
            self.run_bloom_subpass(
                command_buffer,
                self.ping_framebuffers[image_index],
                bloom_extent,
                &clear_values,
                self.blur_pipeline,
                self.blur_pipeline_layout,
                self.pong_sets[image_index],
                as_bytes(&even_pc),
            );
        }
    }

    /// Record the fullscreen composite (`scene + bloom * strength`) inside the
    /// active swapchain render pass before ImGui draws.
    pub(super) fn record_composite(
        &self,
        command_buffer: vk::CommandBuffer,
        image_index: usize,
        bloom: Bloom,
    ) {
        let pc = CompositePushConstants {
            strength: [bloom.strength[0], bloom.strength[1], bloom.strength[2], 0.0],
        };
        self.device.cmd_bind_pipeline(
            command_buffer,
            vk::PipelineBindPoint::GRAPHICS,
            self.composite_pipeline,
        );
        self.device.cmd_bind_descriptor_sets(
            command_buffer,
            vk::PipelineBindPoint::GRAPHICS,
            self.composite_pipeline_layout,
            0,
            &[self.composite_sets[image_index]],
            &[],
        );
        self.device.cmd_push_constants(
            command_buffer,
            self.composite_pipeline_layout,
            vk::ShaderStageFlags::FRAGMENT,
            0,
            as_bytes(&pc),
        );
        unsafe {
            self.device.vk_device().cmd_draw(command_buffer, 3, 1, 0, 0);
        }
    }

    pub(super) fn prepare_custom_effect(
        &self,
        effect: &crate::rendering::CustomFullscreenEffect,
    ) -> bool {
        let Some(shader) = effect.source.shader_bytes() else {
            return false;
        };
        self.custom_effects
            .borrow_mut()
            .entry(effect.id)
            .or_insert_with(|| {
                match Self::create_shader_module(&self.device, shader).and_then(|frag_module| {
                    match Self::create_fullscreen_pipeline(
                        &self.device,
                        self.vert_module,
                        frag_module,
                        self.single_tex_layout,
                        effect.push_constant_bytes as u32,
                        self.composite_render_pass,
                        self.swapchain_extent,
                        false,
                    ) {
                        Ok((layout, pipeline)) => Ok((frag_module, layout, pipeline)),
                        Err(err) => {
                            self.device.destroy_shader_module(frag_module);
                            Err(Box::new(err))
                        }
                    }
                }) {
                    Ok(created) => Some(created),
                    Err(err) => {
                        log::warn!(
                            "failed to compile custom fullscreen effect '{}': {:?}",
                            effect.id,
                            err
                        );
                        None
                    }
                }
            })
            .is_some()
    }

    pub(super) fn prepare_history(
        &mut self,
        requested: Option<&FullscreenHistory>,
        allocator: &Rc<DeviceAllocator>,
        format: vk::Format,
        extent: vk::Extent2D,
    ) -> bool {
        if let Some((playback, pass)) = &self.history {
            if requested.is_some_and(|history| Rc::ptr_eq(playback, &history.playback)) {
                return pass.is_some();
            }
            if pass.is_some() {
                // Other swapchain images can still have submitted reads from this ring.
                self.device.wait_idle();
            }
            self.history = None;
        }
        let Some(history) = requested else {
            return false;
        };
        let pass = match FrameHistoryPass::new(
            self.device.clone(),
            allocator,
            format,
            extent,
            self.swapchain_extent,
            self.composite_render_pass,
            self.vert_module,
            self.sampler,
            self.single_tex_layout,
        ) {
            Ok(pass) => Some(pass),
            Err(error) => {
                log::warn!("Fullscreen history unavailable: {error}");
                None
            }
        };
        let prepared = pass.is_some();
        self.history = Some((history.playback.clone(), pass));
        prepared
    }

    pub(super) fn capture_history(
        &self,
        cmd: vk::CommandBuffer,
        source: vk::Image,
        effect: Option<&CustomFullscreenEffect>,
    ) {
        if let Some(history) = effect.and_then(CustomFullscreenEffect::history)
            && let Some((_, Some(pass))) = &self.history
        {
            pass.capture(cmd, source, history.delta_sec);
        }
    }

    pub(super) fn record_scene_present(
        &self,
        command_buffer: vk::CommandBuffer,
        image_index: usize,
        custom_effect: Option<crate::rendering::CustomFullscreenEffect>,
    ) {
        if let Some(effect) = custom_effect {
            if effect.history().is_some() {
                if let Some((_, Some(pass))) = &self.history {
                    pass.draw(command_buffer);
                }
                return;
            }
            let pipeline = self
                .custom_effects
                .borrow()
                .get(effect.id)
                .copied()
                .flatten();
            if let Some((_, layout, pipeline)) = pipeline {
                self.device.cmd_bind_pipeline(
                    command_buffer,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline,
                );
                self.device.cmd_bind_descriptor_sets(
                    command_buffer,
                    vk::PipelineBindPoint::GRAPHICS,
                    layout,
                    0,
                    &[self.scene_sets[image_index]],
                    &[],
                );
                let byte_len = (effect.push_constant_bytes as usize).min(16);
                if byte_len > 0 {
                    let bytes = &as_bytes(&effect.push_constants)[..byte_len];
                    self.device.cmd_push_constants(
                        command_buffer,
                        layout,
                        vk::ShaderStageFlags::FRAGMENT,
                        0,
                        bytes,
                    );
                }
                unsafe {
                    self.device.vk_device().cmd_draw(command_buffer, 3, 1, 0, 0);
                }
                return;
            }
        }
        self.device.cmd_bind_pipeline(
            command_buffer,
            vk::PipelineBindPoint::GRAPHICS,
            self.present_pipeline,
        );
        self.device.cmd_bind_descriptor_sets(
            command_buffer,
            vk::PipelineBindPoint::GRAPHICS,
            self.present_pipeline_layout,
            0,
            &[self.scene_sets[image_index]],
            &[],
        );
        unsafe {
            self.device.vk_device().cmd_draw(command_buffer, 3, 1, 0, 0);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_bloom_subpass(
        &self,
        command_buffer: vk::CommandBuffer,
        framebuffer: vk::Framebuffer,
        extent: vk::Extent2D,
        clear_values: &[vk::ClearValue],
        pipeline: vk::Pipeline,
        layout: vk::PipelineLayout,
        descriptor_set: vk::DescriptorSet,
        push_bytes: &[u8],
    ) {
        let begin_info = vk::RenderPassBeginInfo::default()
            .render_pass(self.bloom_render_pass)
            .framebuffer(framebuffer)
            .render_area(
                vk::Rect2D::default()
                    .offset(vk::Offset2D { x: 0, y: 0 })
                    .extent(extent),
            )
            .clear_values(clear_values);
        self.device
            .cmd_begin_render_pass(command_buffer, &begin_info, vk::SubpassContents::INLINE);
        self.device
            .cmd_bind_pipeline(command_buffer, vk::PipelineBindPoint::GRAPHICS, pipeline);
        self.device.cmd_bind_descriptor_sets(
            command_buffer,
            vk::PipelineBindPoint::GRAPHICS,
            layout,
            0,
            &[descriptor_set],
            &[],
        );
        self.device.cmd_push_constants(
            command_buffer,
            layout,
            vk::ShaderStageFlags::FRAGMENT,
            0,
            push_bytes,
        );
        unsafe {
            self.device.vk_device().cmd_draw(command_buffer, 3, 1, 0, 0);
        }
        self.device.cmd_end_render_pass(command_buffer);
    }

    pub(super) fn create_bloom_render_pass(
        device: &Rc<Device>,
        color_format: vk::Format,
    ) -> Result<vk::RenderPass, vk::Result> {
        let color_attachment = vk::AttachmentDescription::default()
            .format(color_format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);

        let color_ref = [vk::AttachmentReference::default()
            .attachment(0)
            .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)];
        let subpass = [vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&color_ref)];
        let deps = [
            vk::SubpassDependency::default()
                .src_subpass(vk::SUBPASS_EXTERNAL)
                .dst_subpass(0)
                .src_stage_mask(
                    vk::PipelineStageFlags::FRAGMENT_SHADER
                        | vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                )
                .src_access_mask(
                    vk::AccessFlags::SHADER_READ | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                )
                .dst_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE),
            vk::SubpassDependency::default()
                .src_subpass(0)
                .dst_subpass(vk::SUBPASS_EXTERNAL)
                .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
                .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags::FRAGMENT_SHADER)
                .dst_access_mask(vk::AccessFlags::SHADER_READ),
        ];
        let attachments = [color_attachment];
        let info = vk::RenderPassCreateInfo::default()
            .attachments(&attachments)
            .subpasses(&subpass)
            .dependencies(&deps);
        device.create_render_pass(&info)
    }

    fn create_bloom_target(
        device: &Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        color_format: vk::Format,
        render_pass: vk::RenderPass,
    ) -> Result<(Image, ImageView, vk::Framebuffer), Box<dyn std::error::Error>> {
        let img = Image::new_color_attachment_image_with(
            allocator,
            BLOOM_SIZE,
            BLOOM_SIZE,
            color_format,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
        )?;
        let view =
            ImageView::new_color_image_view(device.clone(), img.vk_image(), color_format, 1)?;
        let attachments = [view.vk_image_view()];
        let fb_info = vk::FramebufferCreateInfo::default()
            .render_pass(render_pass)
            .attachments(&attachments)
            .width(BLOOM_SIZE)
            .height(BLOOM_SIZE)
            .layers(1);
        let fb = device.create_framebuffer(&fb_info)?;
        Ok((img, view, fb))
    }

    pub(super) fn write_single_sampler(
        device: &Rc<Device>,
        set: vk::DescriptorSet,
        view: vk::ImageView,
        sampler: vk::Sampler,
    ) {
        let info = [vk::DescriptorImageInfo::default()
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .image_view(view)
            .sampler(sampler)];
        let write = [vk::WriteDescriptorSet::default()
            .dst_set(set)
            .dst_binding(0)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .image_info(&info)];
        device.update_descriptor_sets(&write, &[]);
    }

    fn write_composite_samplers(
        device: &Rc<Device>,
        set: vk::DescriptorSet,
        scene_view: vk::ImageView,
        bloom_view: vk::ImageView,
        sampler: vk::Sampler,
    ) {
        let scene_info = [vk::DescriptorImageInfo::default()
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .image_view(scene_view)
            .sampler(sampler)];
        let bloom_info = [vk::DescriptorImageInfo::default()
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .image_view(bloom_view)
            .sampler(sampler)];
        let writes = [
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .image_info(&scene_info),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(1)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .image_info(&bloom_info),
        ];
        device.update_descriptor_sets(&writes, &[]);
    }

    pub(super) fn create_shader_module(
        device: &Rc<Device>,
        bytes: &[u8],
    ) -> Result<vk::ShaderModule, Box<dyn std::error::Error>> {
        let mut cursor = std::io::Cursor::new(bytes);
        let code = ash::util::read_spv(&mut cursor)?;
        let info = vk::ShaderModuleCreateInfo::default().code(&code);
        Ok(device.create_shader_module(&info)?)
    }

    pub(super) fn create_fullscreen_pipeline(
        device: &Rc<Device>,
        vert_module: vk::ShaderModule,
        frag_module: vk::ShaderModule,
        set_layout: vk::DescriptorSetLayout,
        push_constant_size: u32,
        render_pass: vk::RenderPass,
        extent: vk::Extent2D,
        additive: bool,
    ) -> Result<(vk::PipelineLayout, vk::Pipeline), vk::Result> {
        Self::create_fullscreen_pipeline_with_blend(
            device,
            vert_module,
            frag_module,
            set_layout,
            push_constant_size,
            render_pass,
            extent,
            if additive {
                FullscreenBlend::Additive
            } else {
                FullscreenBlend::Opaque
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn create_fullscreen_pipeline_with_blend(
        device: &Rc<Device>,
        vert_module: vk::ShaderModule,
        frag_module: vk::ShaderModule,
        set_layout: vk::DescriptorSetLayout,
        push_constant_size: u32,
        render_pass: vk::RenderPass,
        extent: vk::Extent2D,
        blend: FullscreenBlend,
    ) -> Result<(vk::PipelineLayout, vk::Pipeline), vk::Result> {
        let set_layouts = [set_layout];
        let pc_ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::FRAGMENT)
            .offset(0)
            .size(push_constant_size)];
        let layout_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&set_layouts)
            .push_constant_ranges(if push_constant_size == 0 {
                &[]
            } else {
                &pc_ranges
            });
        let pipeline_layout = device.create_pipeline_layout(&layout_info)?;

        let entry = CString::new("main").unwrap();
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(vert_module)
                .name(&entry),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(frag_module)
                .name(&entry),
        ];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewports = [vk::Viewport::default()
            .x(0.0)
            .y(0.0)
            .width(extent.width as f32)
            .height(extent.height as f32)
            .min_depth(0.0)
            .max_depth(1.0)];
        let scissors = [vk::Rect2D::default()
            .offset(vk::Offset2D { x: 0, y: 0 })
            .extent(extent)];
        let viewport_state = vk::PipelineViewportStateCreateInfo::default()
            .viewports(&viewports)
            .scissors(&scissors);
        let rasterizer = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::CLOCKWISE)
            .line_width(1.0);
        let multisampling = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(false)
            .depth_write_enable(false);
        let attachment = vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::RGBA);
        let color_blend_attachments = [match blend {
            FullscreenBlend::Opaque => attachment,
            FullscreenBlend::Additive => attachment
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::ONE)
                .dst_color_blend_factor(vk::BlendFactor::ONE)
                .color_write_mask(
                    vk::ColorComponentFlags::R
                        | vk::ColorComponentFlags::G
                        | vk::ColorComponentFlags::B,
                ),
            FullscreenBlend::SourceAlpha => attachment
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
                .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .src_alpha_blend_factor(vk::BlendFactor::SRC_ALPHA)
                .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA),
        }];
        let color_blending =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&color_blend_attachments);

        let info = [vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&input_assembly)
            .viewport_state(&viewport_state)
            .rasterization_state(&rasterizer)
            .multisample_state(&multisampling)
            .depth_stencil_state(&depth_stencil)
            .color_blend_state(&color_blending)
            .layout(pipeline_layout)
            .render_pass(render_pass)
            .subpass(0)];

        let pipelines = device
            .create_graphics_pipelines(&info)
            .map_err(|(pipelines, e)| {
                for pipeline in pipelines.into_iter().filter(|p| *p != vk::Pipeline::null()) {
                    device.destroy_pipeline(pipeline);
                }
                device.destroy_pipeline_layout(pipeline_layout);
                e
            })?;
        Ok((pipeline_layout, pipelines[0]))
    }
}

impl Drop for BloomPass {
    fn drop(&mut self) {
        drop(self.history.take());
        self.device.destroy_pipeline(self.bright_pipeline);
        self.device
            .destroy_pipeline_layout(self.bright_pipeline_layout);
        self.device.destroy_pipeline(self.blur_pipeline);
        self.device
            .destroy_pipeline_layout(self.blur_pipeline_layout);
        self.device.destroy_pipeline(self.composite_pipeline);
        self.device
            .destroy_pipeline_layout(self.composite_pipeline_layout);
        for (frag_module, layout, pipeline) in self
            .custom_effects
            .borrow_mut()
            .drain()
            .filter_map(|(_, pipeline)| pipeline)
        {
            self.device.destroy_pipeline(pipeline);
            self.device.destroy_pipeline_layout(layout);
            self.device.destroy_shader_module(frag_module);
        }
        self.device.destroy_pipeline(self.present_pipeline);
        self.device
            .destroy_pipeline_layout(self.present_pipeline_layout);

        self.device.destroy_shader_module(self.vert_module);
        self.device.destroy_shader_module(self.bright_frag_module);
        self.device.destroy_shader_module(self.blur_frag_module);
        self.device
            .destroy_shader_module(self.composite_frag_module);
        self.device.destroy_shader_module(self.present_frag_module);

        self.device.destroy_descriptor_pool(self.descriptor_pool);
        self.device
            .destroy_descriptor_set_layout(self.single_tex_layout);
        self.device
            .destroy_descriptor_set_layout(self.composite_layout);
        self.device.destroy_sampler(self.sampler);

        for fb in &self.scene_framebuffers {
            self.device.destroy_framebuffer(*fb);
        }
        for fb in &self.ping_framebuffers {
            self.device.destroy_framebuffer(*fb);
        }
        for fb in &self.pong_framebuffers {
            self.device.destroy_framebuffer(*fb);
        }
        self.device.destroy_render_pass(self.bloom_render_pass);
    }
}

fn as_bytes<T: Copy>(val: &T) -> &[u8] {
    unsafe { std::slice::from_raw_parts((val as *const T) as *const u8, std::mem::size_of::<T>()) }
}
