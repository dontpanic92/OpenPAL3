//! Headless offscreen Vulkan scene renderer for GPU pixel-readback tests.
//!
//! Uses the same `VulkanComponentFactory`, `FrameScratch` culling/bucketing,
//! `DrawFrame` instance preparation, `ScenePreparer`, and `FramePlan` execution
//! path as [`super::VulkanRenderingEngine`], without requiring a window or
//! swapchain.

use std::rc::Rc;
use std::sync::Arc;

use ash::vk;
use crosscom::ComRc;

use crate::comdef::IScene;
use crate::math::{BoundingSphere, Rect};
use crate::rendering::{
    BackendCapabilities, ComponentFactory, DefaultScenePreparer, DrawListKind, FrameClocks,
    FramePass, RenderCandidate, ScenePrepareContext, ScenePreparer, ViewPurpose,
};
use crate::scene::{CoreScene, ISceneExt, SceneLighting};

use super::adhoc_command_runner::AdhocCommandRunner;
use super::buffer::{Buffer, BufferType};
use super::creation_helpers;
use super::culling::FrameScratch;
use super::descriptor_managers::DescriptorManager;
use super::device::Device;
use super::draw_frame::DrawFrame;
use super::factory::VulkanComponentFactory;
use super::image::Image;
use super::image_view::ImageView;
use super::instance::Instance;
use super::pipeline_manager::PipelineManager;
use super::render_pass::RenderPass;
use super::uniform_buffers::{DynamicUniformBufferManager, PerFrameUniformBuffer};
use super::vulkan_engine::VulkanRenderingEngine;

/// Headless Vulkan offscreen renderer that renders any [`IScene`] through its
/// installed [`ScenePreparer`] and [`crate::rendering::FramePlan`] and reads
/// back RGBA8 pixels.
pub struct HeadlessSceneRenderer {
    extent: vk::Extent2D,
    factory: Rc<VulkanComponentFactory>,
    descriptors: Rc<DescriptorManager>,
    frame_sets: Vec<vk::DescriptorSet>,
    ubo: Buffer,
    pipelines: PipelineManager,
    draw_frame: DrawFrame,
    scratch: FrameScratch,
    framebuffer: vk::Framebuffer,
    render_pass: RenderPass,
    _color_view: ImageView,
    _depth_view: ImageView,
    color: Image,
    _depth: Image,
    readback: Buffer,
    runner: Rc<AdhocCommandRunner>,
    command_pool: vk::CommandPool,
    _allocator: Rc<vk_mem::Allocator>,
    device: Rc<Device>,
    _instance: Rc<Instance>,
}

impl HeadlessSceneRenderer {
    /// Creates a headless Vulkan renderer of `width × height` RGBA8 pixels.
    /// Returns `None` if no Vulkan loader or graphics-capable device is present.
    pub fn try_new(width: u32, height: u32) -> Option<Self> {
        let entry = Rc::new(unsafe { ash::Entry::load().ok()? });
        let instance = Rc::new(Instance::new(entry));
        let physical = creation_helpers::get_physical_device(instance.vk_instance()).ok()?;
        let family = unsafe {
            instance
                .vk_instance()
                .get_physical_device_queue_family_properties(physical)
        }
        .iter()
        .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS))?
            as u32;

        let device = Rc::new(Device::new(instance.clone(), physical, family));
        let allocator = Rc::new(unsafe {
            vk_mem::Allocator::new(vk_mem::AllocatorCreateInfo::new(
                instance.vk_instance(),
                device.vk_device(),
                physical,
            ))
            .ok()?
        });
        let command_pool = device
            .create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(family))
            .ok()?;
        let runner = Rc::new(AdhocCommandRunner::new(
            device.clone(),
            command_pool,
            device.get_device_queue(family, 0),
        ));
        let descriptors = Rc::new(
            DescriptorManager::new(device.clone(), &instance, physical, &allocator, &runner)
                .ok()?,
        );
        let dub_manager = Arc::new(DynamicUniformBufferManager::new(
            instance
                .get_physical_device_properties(physical)
                .limits
                .min_uniform_buffer_offset_alignment,
        ));
        let factory = Rc::new(VulkanComponentFactory::new_headless(
            instance.clone(),
            physical,
            device.clone(),
            &allocator,
            &descriptors,
            &dub_manager,
            &runner,
        ));

        let extent = vk::Extent2D { width, height };
        let color = Image::new_color_attachment_image_with(
            &allocator,
            width,
            height,
            vk::Format::R8G8B8A8_UNORM,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
        )
        .ok()?;
        let depth =
            Image::new_depth_image(instance.vk_instance(), physical, &allocator, width, height)
                .ok()?;
        let color_view =
            ImageView::new_color_image_view(device.clone(), color.vk_image(), color.vk_format(), 1)
                .ok()?;
        let depth_view =
            ImageView::new_depth_image_view(device.clone(), depth.vk_image(), depth.vk_format())
                .ok()?;
        let render_pass = RenderPass::new_offscreen_blit_src(
            device.clone(),
            color.vk_format(),
            depth.vk_format(),
        );
        let attachments = [color_view.vk_image_view(), depth_view.vk_image_view()];
        let framebuffer = device
            .create_framebuffer(
                &vk::FramebufferCreateInfo::default()
                    .render_pass(render_pass.vk_render_pass())
                    .attachments(&attachments)
                    .width(width)
                    .height(height)
                    .layers(1),
            )
            .ok()?;

        let pipelines = PipelineManager::new(
            device.clone(),
            &descriptors,
            color.vk_format(),
            depth.vk_format(),
            extent,
        );
        let identity = crate::math::Mat44::new_identity();
        let ubo = Buffer::new_dynamic_buffer_with_data(
            &allocator,
            BufferType::Uniform,
            &[PerFrameUniformBuffer::new(&identity, &identity)],
        )
        .ok()?;
        let frame_sets = descriptors
            .allocate_per_frame_descriptor_sets(std::slice::from_ref(&ubo))
            .ok()?;
        let readback = Buffer::new_staging_dst(&allocator, (width * height * 4) as usize).ok()?;
        let draw_frame = DrawFrame::new(&allocator, &descriptors, &dub_manager);

        Some(Self {
            extent,
            factory,
            descriptors,
            frame_sets,
            ubo,
            pipelines,
            draw_frame,
            scratch: FrameScratch::new(),
            framebuffer,
            render_pass,
            _color_view: color_view,
            _depth_view: depth_view,
            color,
            _depth: depth,
            readback,
            runner,
            command_pool,
            device,
            _allocator: allocator,
            _instance: instance,
        })
    }

    /// Returns the component factory backed by this headless Vulkan device.
    pub fn factory(&self) -> Rc<dyn ComponentFactory> {
        self.factory.as_component_factory()
    }

    /// Renders `scene` once using its installed [`ScenePreparer`] and returns
    /// the tight RGBA8 pixel buffer (`width * height * 4` bytes).
    pub fn render_scene_rgba(&mut self, scene: &ComRc<IScene>, clear_color: [f32; 4]) -> Vec<u8> {
        let core_scene = scene.inner::<CoreScene>();
        let preparer = core_scene.scene_preparer();
        let entities = scene.visible_entities();

        let (camera_view, camera_proj) = {
            let camera = scene.camera();
            self.scratch.bucketize_visible(
                &entities,
                &camera,
                false,
                None,
                Some(preparer.as_ref()),
                1.0,
                crate::scene::WaterReflectionScope::Full,
            );
            (
                crate::math::Mat44::inversed(camera.transform().matrix()),
                *camera.projection_matrix(),
            )
        };

        let (
            ambient,
            gpu_lights,
            sun,
            fog,
            _,
            _,
            scene_lights,
            emissive_scale,
            custom_fog,
            grass_lighting,
            _,
            _,
        ) = VulkanRenderingEngine::collect_scene_lights(scene);

        let lighting_ref = core_scene.lighting();
        let lighting: &SceneLighting = &lighting_ref;
        self.draw_frame.prepare_visible_with_quads(
            &self.scratch.visible_for_prepare,
            &[],
            &[],
            &scene_lights,
            preparer.as_ref(),
        );

        let mut ubo = PerFrameUniformBuffer::new(&camera_view, &camera_proj);
        ubo.set_lighting(ambient, &gpu_lights);
        ubo.set_sun(sun);
        ubo.set_custom_params(lighting.custom_frame_params);
        ubo.set_fog(fog);
        ubo.set_custom_fog(custom_fog.0, custom_fog.1);
        ubo.set_emissive_scale(emissive_scale);
        ubo.set_grass_lighting(grass_lighting);
        self.ubo.copy_memory_from(&[ubo]);

        let candidates: Vec<RenderCandidate> = self
            .scratch
            .opaque
            .iter()
            .zip(self.scratch.opaque_meta.iter())
            .chain(
                self.scratch
                    .cutout
                    .iter()
                    .zip(self.scratch.cutout_meta.iter()),
            )
            .chain(
                self.scratch
                    .transparent_ordered
                    .iter()
                    .zip(self.scratch.transparent_meta.iter()),
            )
            .enumerate()
            .map(|(idx, (obj, meta))| {
                let mat = obj.material();
                let key = mat.key();
                RenderCandidate {
                    candidate_index: idx,
                    entity_index: meta.entity_index,
                    object_index: meta.object_index,
                    program: key.program,
                    blend: key.blend,
                    depth: key.depth,
                    cull: key.cull,
                    casts_shadow: mat.params().casts_shadow,
                    world_bounds: meta.world_bounds.map(|(min, max)| {
                        let center = [
                            0.5 * (min[0] + max[0]),
                            0.5 * (min[1] + max[1]),
                            0.5 * (min[2] + max[2]),
                        ];
                        let dx = max[0] - center[0];
                        let dy = max[1] - center[1];
                        let dz = max[2] - center[2];
                        BoundingSphere {
                            center,
                            radius: (dx * dx + dy * dy + dz * dz).sqrt(),
                        }
                    }),
                    camera_distance_sq: meta.camera_distance_sq,
                }
            })
            .collect();

        let prepared = {
            let camera = scene.camera();
            let ctx = ScenePrepareContext {
                view_purpose: ViewPurpose::Capture,
                camera: Some(&camera),
                viewport_extent: (self.extent.width, self.extent.height),
                clocks: FrameClocks::default(),
                capabilities: BackendCapabilities::BASIC_OFFSCREEN,
                candidates: &candidates,
                lighting,
                opaque_count: self.scratch.opaque.len(),
                cutout_count: self.scratch.cutout.len(),
                transparent_count: self.scratch.transparent_ordered.len(),
                shadow_cascade_counts: &[],
                reflection_sun_count: 0,
                reflection_only_count: 0,
                primary_water: self.scratch.primary_water,
                has_harbor_refraction: false,
                custom_fullscreen_effect: None,
                color_visibility_probe: None,
                shadow_tile_size: None,
            };
            let candidate_view = preparer.prepare_view(&ctx);
            let main_len = candidate_view
                .custom_draws
                .as_ref()
                .map_or(candidates.len(), Vec::len);
            let validate_len = |list: DrawListKind| match list {
                DrawListKind::Main => main_len,
                _ => 0,
            };
            match candidate_view.validate(
                &BackendCapabilities::BASIC_OFFSCREEN,
                candidates.len(),
                validate_len,
            ) {
                Ok(()) => candidate_view,
                Err(_) => DefaultScenePreparer.prepare_view(&ctx),
            }
        };

        let default_draws: Vec<_> = self
            .scratch
            .opaque
            .iter()
            .chain(self.scratch.cutout.iter())
            .chain(self.scratch.transparent_ordered.iter())
            .cloned()
            .collect();
        let draw_list: Vec<_> = match prepared.custom_draws.as_ref() {
            Some(custom) => custom
                .iter()
                .map(|draw| default_draws[draw.candidate_index].clone())
                .collect(),
            None => default_draws,
        };

        let clear_values = [
            vk::ClearValue {
                color: vk::ClearColorValue {
                    float32: clear_color,
                },
            },
            vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue {
                    depth: 1.0,
                    stencil: 0,
                },
            },
        ];

        let frame_set = self.frame_sets[0];
        let framebuffer = self.framebuffer;
        let render_pass = self.render_pass.vk_render_pass();
        let extent = self.extent;
        let color_image = self.color.vk_image();
        let readback_buf = self.readback.vk_buffer();

        self.runner
            .run_commands_one_shot(|device, cb| {
                let begin_info = vk::RenderPassBeginInfo::default()
                    .render_pass(render_pass)
                    .framebuffer(framebuffer)
                    .render_area(vk::Rect2D::default().extent(extent))
                    .clear_values(&clear_values);
                device.cmd_begin_render_pass(*cb, &begin_info, vk::SubpassContents::INLINE);
                device.cmd_set_viewport(
                    *cb,
                    Rect::new(0.0, 0.0, extent.width as f32, extent.height as f32),
                );

                super::swapchain::SwapChain::bind_scene_set(
                    device,
                    &mut self.pipelines,
                    *cb,
                    frame_set,
                    [&draw_list, &[], &[]],
                );
                for pass in prepared.plan.passes() {
                    if let FramePass::DrawRange {
                        list: DrawListKind::Main,
                        range,
                        ..
                    } = pass
                    {
                        super::swapchain::SwapChain::draw_bucket(
                            device,
                            &mut self.pipelines,
                            *cb,
                            draw_list[range.clone()].iter(),
                            &self.draw_frame,
                        );
                    }
                }
                device.cmd_end_render_pass(*cb);

                device.cmd_pipeline_barrier(
                    *cb,
                    vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::DependencyFlags::empty(),
                    &[vk::MemoryBarrier::default()
                        .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
                        .dst_access_mask(vk::AccessFlags::TRANSFER_READ)],
                    &[],
                    &[],
                );
                unsafe {
                    device.vk_device().cmd_copy_image_to_buffer(
                        *cb,
                        color_image,
                        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                        readback_buf,
                        &[vk::BufferImageCopy::default()
                            .image_subresource(
                                vk::ImageSubresourceLayers::default()
                                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                                    .layer_count(1),
                            )
                            .image_extent(vk::Extent3D {
                                width: extent.width,
                                height: extent.height,
                                depth: 1,
                            })],
                    );
                }
            })
            .expect("headless scene draw failed");

        self.readback
            .read_into_vec((extent.width * extent.height * 4) as usize)
    }
}

impl Drop for HeadlessSceneRenderer {
    fn drop(&mut self) {
        self.device.wait_idle();
        self.descriptors
            .free_per_frame_descriptor_sets(&self.frame_sets);
        self.device.destroy_framebuffer(self.framebuffer);
        self.device.destroy_command_pool(self.command_pool);
    }
}
