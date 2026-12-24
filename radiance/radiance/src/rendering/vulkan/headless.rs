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
use crate::math::Rect;
use crate::rendering::{
    BackendCapabilities, ComponentFactory, FrameClocks, FramePlanError, ViewPurpose,
};
use crate::scene::{CoreScene, ISceneExt, SceneLighting};

use super::adhoc_command_runner::{AdhocCommandRunner, OwnedCommandPool};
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
/// installed [`crate::rendering::ScenePreparer`] and [`crate::rendering::FramePlan`]
/// and reads back RGBA8 pixels.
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
        let command_pool = Rc::new(OwnedCommandPool::new(device.clone(), family).ok()?);
        let runner = Rc::new(AdhocCommandRunner::new_with_owned_pool(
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
            device,
            _allocator: allocator,
            _instance: instance,
        })
    }

    /// Returns the component factory backed by this headless Vulkan device.
    pub fn factory(&self) -> Rc<dyn ComponentFactory> {
        self.factory.as_component_factory()
    }

    /// Renders `scene` once using its installed [`crate::rendering::ScenePreparer`]
    /// and returns the tight RGBA8 pixel buffer (`width * height * 4` bytes).
    /// Panics if the preparer returns an invalid [`crate::rendering::PreparedView`];
    /// use [`Self::try_render_scene_rgba`] to assert on validation errors.
    pub fn render_scene_rgba(&mut self, scene: &ComRc<IScene>, clear_color: [f32; 4]) -> Vec<u8> {
        self.try_render_scene_rgba(scene, clear_color)
            .expect("headless scene preparation produced an invalid FramePlan")
    }

    /// Renders `scene` once through the shared [`FrameScratch::prepare_view`] and
    /// [`super::swapchain::SwapChain::record_plan_main_draws`] execution path,
    /// returning `Err(FramePlanError)` instead of falling back when the scene's
    /// preparer emits an invalid plan.
    pub fn try_render_scene_rgba(
        &mut self,
        scene: &ComRc<IScene>,
        clear_color: [f32; 4],
    ) -> Result<Vec<u8>, FramePlanError> {
        let core_scene = scene.inner::<CoreScene>();
        let preparer = core_scene.scene_preparer();
        let entities = scene.visible_entities();

        let (camera_view, camera_proj) = {
            let camera = scene.camera();
            self.scratch.bucketize_visible(
                &entities,
                &camera,
                scene.camera_distance_opt_enabled(),
                None,
                Some(preparer.as_ref()),
                scene.lighting().water_reflection_far_scale,
                scene.lighting().water_reflection_scope,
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

        let execution = {
            let camera = scene.camera();
            self.scratch.prepare_view(
                Some(core_scene),
                ViewPurpose::Capture,
                Some(&camera),
                (self.extent.width, self.extent.height),
                FrameClocks {
                    elapsed_seconds: 0.0,
                    elapsed_ms: 0,
                    water_time: core_scene.water_time(),
                },
                BackendCapabilities::BASIC_OFFSCREEN,
                None,
                None,
                None,
            )?
        };
        let draw_list = execution.main_draws;
        let compiled = execution.compiled;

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
        let viewport = Rect::new(0.0, 0.0, extent.width as f32, extent.height as f32);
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
                device.cmd_set_viewport(*cb, viewport);

                super::swapchain::SwapChain::bind_scene_set(
                    device,
                    &mut self.pipelines,
                    *cb,
                    frame_set,
                    [&draw_list, &[], &[]],
                );
                super::swapchain::SwapChain::record_compiled_main_ops(
                    device,
                    &mut self.pipelines,
                    *cb,
                    frame_set,
                    &compiled.main_before_refraction,
                    &draw_list,
                    &self.draw_frame,
                    viewport,
                    &clear_values,
                );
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

        Ok(self
            .readback
            .read_into_vec((extent.width * extent.height * 4) as usize))
    }
}

impl Drop for HeadlessSceneRenderer {
    fn drop(&mut self) {
        self.device.wait_idle();
        self.descriptors
            .free_per_frame_descriptor_sets(&self.frame_sets);
        self.device.destroy_framebuffer(self.framebuffer);
    }
}
