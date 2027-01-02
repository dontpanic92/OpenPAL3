//! Headless offscreen Vulkan scene renderer for GPU pixel-readback tests.
//!
//! Uses the same `VulkanComponentFactory`, `FrameScratch` culling/bucketing,
//! `DrawFrame` instance preparation, `ScenePreparer`, and `FramePlan` execution
//! path as [`super::VulkanRenderingEngine`], without requiring a window or
//! swapchain.

use super::allocator::DeviceAllocator;
use std::sync::Arc;
use std::{any::Any, rc::Rc};

use ash::vk;
use crosscom::ComRc;

use crate::comdef::IScene;
use crate::math::{Mat44, Rect};
use crate::rendering::{
    AddressMode, BackendCapabilities, ComponentFactory, FrameClocks, FramePlanError,
    Pal4ShadowMaskBatch, Pal4ShadowReceiverVertex, Pal4WorldShadow, ViewPurpose,
};
use crate::scene::{CoreScene, ISceneExt, SceneLighting};

use super::adhoc_command_runner::{AdhocCommandRunner, OwnedCommandPool};
use super::bloom::BloomPass;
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
use super::pal4_shadow_filter::{FILTERED_EXTENT, Pal4ShadowReceiver};
use super::pal4_shadow_mask::{Pal4ShadowMask, Pal4ShadowMaskMesh};
use super::pal4_shadow_receiver::{Pal4WorldShadowCache, Pal4WorldShadowDraw};
use super::pipeline_manager::PipelineManager;
use super::render_pass::RenderPass;
use super::sampler::vk_address;
use super::uniform_buffers::{DynamicUniformBufferManager, PerFrameUniformBuffer};
use super::vulkan_engine::VulkanRenderingEngine;

/// Headless Vulkan offscreen renderer that renders any [`IScene`] through its
/// installed [`crate::rendering::ScenePreparer`] and [`crate::rendering::FramePlan`]
/// and reads back RGBA8 pixels. Scene-owned PAL4 shadows use the same draw
/// cache as the swapchain, with one slot because submission is synchronous.
pub struct HeadlessSceneRenderer {
    extent: vk::Extent2D,
    factory: Rc<VulkanComponentFactory>,
    descriptors: Rc<DescriptorManager>,
    frame_sets: Vec<vk::DescriptorSet>,
    ubo: Buffer,
    pipelines: PipelineManager,
    draw_frame: DrawFrame,
    scratch: FrameScratch,
    pal4_world_shadows: Pal4WorldShadowCache,
    framebuffer: vk::Framebuffer,
    render_pass: RenderPass,
    _color_view: ImageView,
    _depth_view: ImageView,
    readback: Option<ReadbackTarget>,
    _depth: Image,
    runner: Rc<AdhocCommandRunner>,
    _allocator: Rc<DeviceAllocator>,
    device: Rc<Device>,
    instance: Rc<Instance>,
    physical_device: vk::PhysicalDevice,
}

struct ReadbackTarget {
    color: Image,
    buffer: Buffer,
}

/// Basic offscreen scene recording on a host-owned Vulkan device and color image.
pub struct HostSceneRenderer(HeadlessSceneRenderer);

impl HostSceneRenderer {
    /// Creates a renderer for one RGBA8 UNORM color attachment. Factory uploads
    /// are encoded into `initialization` until [`Self::finish_initialization`].
    ///
    /// # Safety
    /// The owner must keep the instance, device and single-sampled color image
    /// alive. `initialization` must be recording outside a render pass on the
    /// device's graphics queue family. Submit only after successful creation and
    /// uploads, before any draws; discard this recording if initialization fails.
    /// Retain the renderer and scene until GPU completion. Use only scene
    /// features supported by the host's enabled Vulkan device features.
    pub unsafe fn new(
        instance: ash::Instance,
        physical: vk::PhysicalDevice,
        device: ash::Device,
        owner: Rc<dyn Any>,
        color: vk::Image,
        extent: vk::Extent2D,
        initialization: vk::CommandBuffer,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let instance = Rc::new(Instance::hosted(instance, owner));
        let device = Rc::new(Device::hosted(instance, physical, device));
        let runner = Rc::new(AdhocCommandRunner::hosted(device.clone(), initialization));
        HeadlessSceneRenderer::new_for_target(device, runner, extent, Some((color, initialization)))
            .map(Self)
    }

    pub fn factory(&self) -> Rc<dyn ComponentFactory> {
        self.0.factory()
    }

    /// Closes the upload recording scope. New staged uploads are not supported
    /// after this point.
    pub fn finish_initialization(&self) {
        self.0.runner.finish_host_uploads();
    }

    /// # Safety
    /// The initialization commands must have completed or been discarded.
    pub unsafe fn release_staging(&self) {
        self.0.runner.release_host_staging();
    }

    /// Records a frame with no queue submit or pixel readback.
    ///
    /// # Safety
    /// No prior recording from this renderer may be pending or executable for
    /// later submission. The color image must be synchronized for attachment
    /// writes and in `COLOR_ATTACHMENT_OPTIMAL` (which this leaves unchanged).
    /// `commands` must be recording outside a render pass on the graphics queue
    /// family. Keep the renderer and scene alive until completion, and discard
    /// the recording if this returns an error.
    pub unsafe fn record_scene(
        &mut self,
        scene: &ComRc<IScene>,
        clear_color: [f32; 4],
        commands: vk::CommandBuffer,
    ) -> Result<(), FramePlanError> {
        self.0
            .render_scene(scene, clear_color, None, Some(commands))
    }
}

impl HeadlessSceneRenderer {
    /// Creates a headless Vulkan renderer of `width × height` RGBA8 pixels.
    /// Returns `None` if no Vulkan loader or graphics-capable device is present.
    pub fn try_new(width: u32, height: u32) -> Option<Self> {
        let readback_bytes = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if readback_bytes == 0 {
            return None;
        }
        let entry = Rc::new(unsafe { ash::Entry::load().ok()? });
        let instance = Rc::new(Instance::try_new(entry).ok()?);
        let physical = creation_helpers::get_physical_device(instance.vk_instance()).ok()?;
        let family = unsafe {
            instance
                .vk_instance()
                .get_physical_device_queue_family_properties(physical)
        }
        .iter()
        .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS))?
            as u32;

        let device = Rc::new(Device::try_new(instance.clone(), physical, family, None).ok()?);
        let command_pool = Rc::new(OwnedCommandPool::new(device.clone(), family).ok()?);
        let runner = Rc::new(AdhocCommandRunner::new_with_owned_pool(
            device.clone(),
            command_pool,
            device.get_device_queue(family, 0),
        ));
        Self::new_for_target(device, runner, vk::Extent2D { width, height }, None).ok()
    }

    fn new_for_target(
        device: Rc<Device>,
        runner: Rc<AdhocCommandRunner>,
        extent: vk::Extent2D,
        hosted: Option<(vk::Image, vk::CommandBuffer)>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let vk::Extent2D { width, height } = extent;
        let instance = device.instance().clone();
        let physical = device.physical_device();
        let allocator = DeviceAllocator::new(device.clone())?;
        let descriptors = Rc::new(DescriptorManager::new_with_initialization(
            device.clone(),
            &instance,
            physical,
            &allocator,
            &runner,
            hosted.map(|(_, cb)| cb),
        )?);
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

        let format = vk::Format::R8G8B8A8_UNORM;
        let (color, readback) = if let Some((image, _)) = hosted {
            (image, None)
        } else {
            let color = Image::new_color_attachment_image_with(
                &allocator,
                width,
                height,
                format,
                vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
            )?;
            let buffer = Buffer::new_staging_dst(&allocator, width as usize * height as usize * 4)?;
            (color.vk_image(), Some(ReadbackTarget { color, buffer }))
        };
        let mut depth =
            Image::new_depth_image(instance.vk_instance(), physical, &allocator, width, height)?;
        if let Some((_, cb)) = hosted {
            depth.record_transit_layout(
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
                &device,
                &cb,
            );
        }
        let color_view = ImageView::new_color_image_view(device.clone(), color, format, 1)?;
        let depth_view =
            ImageView::new_depth_image_view(device.clone(), depth.vk_image(), depth.vk_format())?;
        let render_pass = if hosted.is_some() {
            RenderPass::try_new_host_color(device.clone(), format, depth.vk_format())?
        } else {
            RenderPass::new_offscreen_blit_src(device.clone(), format, depth.vk_format())?
        };
        let attachments = [color_view.vk_image_view(), depth_view.vk_image_view()];
        let pipelines = PipelineManager::try_new(
            device.clone(),
            &descriptors,
            format,
            depth.vk_format(),
            extent,
        )?;
        let identity = crate::math::Mat44::new_identity();
        let ubo = Buffer::new_dynamic_buffer_with_data(
            &allocator,
            BufferType::Uniform,
            &[PerFrameUniformBuffer::new(&identity, &identity)],
        )?;
        let draw_frame = DrawFrame::try_new(&allocator, &descriptors, &dub_manager)?;
        let frame_sets =
            descriptors.allocate_per_frame_descriptor_sets(std::slice::from_ref(&ubo))?;
        let framebuffer = device.create_framebuffer(
            &vk::FramebufferCreateInfo::default()
                .render_pass(render_pass.vk_render_pass())
                .attachments(&attachments)
                .width(width)
                .height(height)
                .layers(1),
        )?;

        Ok(Self {
            extent,
            factory,
            scratch: FrameScratch::for_owner(&descriptors),
            descriptors,
            frame_sets,
            ubo,
            pipelines,
            draw_frame,
            pal4_world_shadows: Pal4WorldShadowCache::default(),
            framebuffer,
            render_pass,
            _color_view: color_view,
            _depth_view: depth_view,
            _depth: depth,
            readback,
            runner,
            device,
            _allocator: allocator,
            instance,
            physical_device: physical,
        })
    }

    /// Returns the component factory backed by this headless Vulkan device.
    pub fn factory(&self) -> Rc<dyn ComponentFactory> {
        self.factory.as_component_factory()
    }

    fn readback_target(&self) -> &ReadbackTarget {
        self.readback.as_ref().expect("owned readback target")
    }

    /// Render a synthetic two-color scene through the production fullscreen pipeline.
    /// The left half uses `colors[0]`; the right half uses `colors[1]`.
    pub fn render_fullscreen_split_rgba(
        &mut self,
        effect: crate::rendering::CustomFullscreenEffect,
        colors: [[f32; 4]; 2],
    ) -> Vec<u8> {
        let pass = self.fullscreen_fixture_pass();
        assert!(pass.prepare_custom_effect(&effect));
        self.render_fullscreen_fixture_frame(&pass, effect, colors)
    }

    fn fullscreen_fixture_pass(&self) -> BloomPass {
        BloomPass::new(
            self.device.clone(),
            &self._allocator,
            &self.descriptors,
            self.readback_target().color.vk_format(),
            self._depth.vk_format(),
            self.extent,
            self.render_pass.vk_render_pass(),
            None,
            std::slice::from_ref(&self._depth_view),
        )
        .unwrap()
    }

    fn render_fullscreen_fixture_frame(
        &mut self,
        pass: &BloomPass,
        effect: crate::rendering::CustomFullscreenEffect,
        colors: [[f32; 4]; 2],
    ) -> Vec<u8> {
        let extent = self.extent;
        let clear = [
            vk::ClearValue {
                color: vk::ClearColorValue { float32: colors[0] },
            },
            vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue {
                    depth: 1.,
                    stencil: 0,
                },
            },
        ];
        let area = vk::Rect2D::default().extent(extent);
        self.runner
            .run_commands_one_shot(|device, cb| {
                let scene = vk::RenderPassBeginInfo::default()
                    .render_pass(pass.scene_render_pass())
                    .framebuffer(pass.scene_framebuffer(0))
                    .render_area(area)
                    .clear_values(&clear);
                device.cmd_begin_render_pass(*cb, &scene, vk::SubpassContents::INLINE);
                let x = extent.width / 2;
                unsafe {
                    device.vk_device().cmd_clear_attachments(
                        *cb,
                        &[vk::ClearAttachment::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .color_attachment(0)
                            .clear_value(vk::ClearValue {
                                color: vk::ClearColorValue { float32: colors[1] },
                            })],
                        &[vk::ClearRect::default().layer_count(1).rect(
                            vk::Rect2D::default()
                                .offset(vk::Offset2D { x: x as i32, y: 0 })
                                .extent(vk::Extent2D {
                                    width: extent.width - x,
                                    height: extent.height,
                                }),
                        )],
                    );
                }
                device.cmd_end_render_pass(*cb);
                pass.capture_history(*cb, pass.scene_image(0), Some(&effect));
                let output_clear = [
                    vk::ClearValue {
                        color: vk::ClearColorValue {
                            float32: [0., 0., 0., 1.],
                        },
                    },
                    clear[1],
                ];
                let output = vk::RenderPassBeginInfo::default()
                    .render_pass(self.render_pass.vk_render_pass())
                    .framebuffer(self.framebuffer)
                    .render_area(area)
                    .clear_values(&output_clear);
                device.cmd_begin_render_pass(*cb, &output, vk::SubpassContents::INLINE);
                pass.record_scene_present(*cb, 0, Some(effect));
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
                        self.readback_target().color.vk_image(),
                        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                        self.readback_target().buffer.vk_buffer(),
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
            .unwrap();
        self.readback
            .as_mut()
            .expect("owned readback target")
            .buffer
            .read_into_vec((extent.width * extent.height * 4) as usize)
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
    /// reporting invalid plans and failed upload batches instead of drawing.
    pub fn try_render_scene_rgba(
        &mut self,
        scene: &ComRc<IScene>,
        clear_color: [f32; 4],
    ) -> Result<Vec<u8>, FramePlanError> {
        self.render_scene_with_shadow(scene, clear_color, None)
    }

    fn render_scene_with_shadow(
        &mut self,
        scene: &ComRc<IScene>,
        clear_color: [f32; 4],
        shadow: Option<(&Pal4WorldShadowDraw, &Mat44)>,
    ) -> Result<Vec<u8>, FramePlanError> {
        self.render_scene(scene, clear_color, shadow, None)?;
        Ok(self
            .readback
            .as_mut()
            .expect("owned readback target")
            .buffer
            .read_into_vec((self.extent.width * self.extent.height * 4) as usize))
    }

    fn render_scene(
        &mut self,
        scene: &ComRc<IScene>,
        clear_color: [f32; 4],
        shadow: Option<(&Pal4WorldShadowDraw, &Mat44)>,
        host_commands: Option<vk::CommandBuffer>,
    ) -> Result<(), FramePlanError> {
        self.runner
            .prepare_uploads_for_render()
            .map_err(FramePlanError::UploadBatch)?;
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
            if let Some(error) = self.scratch.resource_error {
                return Err(FramePlanError::DrawResource(error));
            }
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
        let elapsed = core_scene.capture_elapsed().unwrap_or_default();
        let elapsed_ms = elapsed.as_millis() as u64;
        let elapsed_seconds = super::vulkan_engine::shader_time_seconds(elapsed);
        self.draw_frame.set_elapsed_ms(elapsed_ms);
        self.draw_frame
            .prepare_visible_with_quads(
                &self.scratch.visible_for_prepare,
                &[],
                &[],
                &scene_lights,
                preparer.as_ref(),
            )
            .map_err(|error| FramePlanError::BackendRecording(error.to_string()))?;

        let mut ubo = PerFrameUniformBuffer::new(&camera_view, &camera_proj);
        ubo.set_lighting(ambient, &gpu_lights);
        ubo.set_sun(sun);
        ubo.set_custom_params(lighting.custom_frame_params);
        ubo.set_fog(fog);
        ubo.set_custom_fog(custom_fog.0, custom_fog.1);
        ubo.set_emissive_scale(emissive_scale);
        ubo.set_time(elapsed_seconds);
        ubo.set_grass_lighting(grass_lighting);
        self.ubo
            .try_copy_memory_from(&[ubo])
            .map_err(|error| FramePlanError::BackendRecording(error.to_string()))?;

        let execution = {
            let camera = scene.camera();
            self.scratch.prepare_view(
                Some(core_scene),
                ViewPurpose::Capture,
                Some(&camera),
                (self.extent.width, self.extent.height),
                FrameClocks {
                    elapsed_seconds,
                    elapsed_ms,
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
        let projections = shadow
            .is_none()
            .then(|| Pal4WorldShadow::for_scene(core_scene))
            .flatten();
        let projections = projections.as_deref().map_or(&[][..], Vec::as_slice);
        let world_to_clip = Mat44::multiplied(&camera_proj, &camera_view);
        let scissor = vk::Rect2D::default().extent(extent);
        self.pal4_world_shadows.prepare(
            0,
            render_pass,
            projections,
            &self.device,
            self.instance.vk_instance(),
            self.physical_device,
            &self._allocator,
            &self.runner,
            &self.descriptors,
        );

        let mut record = |device: &Rc<Device>, cb: &vk::CommandBuffer| {
            if let Some((shadow, actor_to_clip)) = shadow {
                shadow.record_mask(*cb, actor_to_clip);
            }
            self.pal4_world_shadows.record_masks(0, *cb);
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
            )?;
            let record_receivers = || {
                device.cmd_set_viewport(*cb, viewport);
                self.pal4_world_shadows
                    .record_receivers(0, *cb, &world_to_clip, scissor)
            };
            let projected = self.pal4_world_shadows.projected_bindings(0);
            super::swapchain::SwapChain::record_main_ops(
                device,
                &mut self.pipelines,
                *cb,
                frame_set,
                &compiled.main_before_refraction,
                &draw_list,
                &self.draw_frame,
                viewport,
                &clear_values,
                (!projections.is_empty()).then_some((
                    compiled.pal4_shadow_before.unwrap_or(usize::MAX),
                    &record_receivers as &dyn Fn() -> bool,
                )),
                &mut super::material::StageZeroAddressState::default(),
                (!projected.is_empty()).then_some(&projected),
            )?;
            if let Some((shadow, _)) = shadow {
                device.cmd_set_viewport(*cb, viewport);
                shadow.record_receivers(*cb, &world_to_clip, scissor);
            }
            device.cmd_end_render_pass(*cb);

            let Some(readback) = &self.readback else {
                return Ok(());
            };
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
                    readback.color.vk_image(),
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    readback.buffer.vk_buffer(),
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
            Ok(())
        };
        let result = if let Some(cb) = host_commands {
            record(&self.device, &cb)
        } else {
            self.runner.try_run_commands_one_shot(record)
        };
        result.map_err(|error| FramePlanError::BackendRecording(error.to_string()))?;
        self.draw_frame.commit_uv_draws();
        Ok(())
    }
}

impl Drop for HeadlessSceneRenderer {
    fn drop(&mut self) {
        if self.readback.is_some() {
            self.device.wait_idle();
        }
        self.descriptors
            .free_per_frame_descriptor_sets(&self.frame_sets);
        self.device.destroy_framebuffer(self.framebuffer);
    }
}

impl HeadlessSceneRenderer {
    /// Render a scene and apply one unfogged PAL4 BSP shadow projection.
    pub fn render_pal4_world_shadow_rgba(
        &mut self,
        scene: &ComRc<IScene>,
        clear_color: [f32; 4],
        batches: &[Pal4ShadowMaskBatch],
        actor_to_clip: &Mat44,
        receivers: &[Pal4ShadowReceiverVertex],
        filter_address: AddressMode,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        if receivers.is_empty() || batches.is_empty() {
            return Ok(self.try_render_scene_rgba(scene, clear_color)?);
        }
        let mask = self.create_pal4_world_shadow_mask(batches, filter_address)?;
        let draw = Pal4WorldShadowDraw::new(
            self.device.clone(),
            &self._allocator,
            self.render_pass.vk_render_pass(),
            mask,
            receivers,
        )?;
        Ok(self.render_scene_with_shadow(scene, clear_color, Some((&draw, actor_to_clip)))?)
    }

    /// Render PAL4's ordinary proxy batches through its world-triangle
    /// mask path and read back the 32×32 RGBA8 filtered mask.
    pub fn render_pal4_world_shadow_mask(
        &self,
        batches: &[Pal4ShadowMaskBatch],
        actor_to_clip: &Mat44,
        filter_address: AddressMode,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        self.read_pal4_shadow_mask(
            batches,
            actor_to_clip,
            filter_address,
            Pal4ShadowReceiver::WorldTriangles,
        )
    }

    /// Read back the alternate receiver's mask, without inverting it.
    /// `depth_fade` supplies the projector's reach and visible actor's local radius.
    pub fn render_pal4_projected_shadow_mask(
        &self,
        batches: &[Pal4ShadowMaskBatch],
        actor_to_clip: &Mat44,
        filter_address: AddressMode,
        strength: f32,
        depth_fade: Option<(f32, f32)>,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        use super::pal4_shadow_filter::ProjectedMaskLevels;

        if !strength.is_finite()
            || strength.abs() > 1.
            || depth_fade.is_some_and(|(reach, radius)| {
                !reach.is_finite() || reach < 0. || !radius.is_finite() || radius <= 0.
            })
        {
            return Err("invalid PAL4 projected shadow strength or depth-fade parameters".into());
        }
        let receiver = if strength.abs() == 1. && depth_fade.is_none() {
            Pal4ShadowReceiver::Projected
        } else {
            Pal4ShadowReceiver::ProjectedAdjusted(ProjectedMaskLevels::new(strength, depth_fade))
        };
        self.read_pal4_shadow_mask(batches, actor_to_clip, filter_address, receiver)
    }

    fn read_pal4_shadow_mask(
        &self,
        batches: &[Pal4ShadowMaskBatch],
        actor_to_clip: &Mat44,
        filter_address: AddressMode,
        receiver: Pal4ShadowReceiver,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mask = self.create_pal4_shadow_mask(batches, filter_address, receiver)?;
        let len = (FILTERED_EXTENT.width * FILTERED_EXTENT.height * 4) as usize;
        let mut readback = Buffer::new_staging_dst(&self._allocator, len)?;
        self.runner.run_commands_one_shot(|device, &cb| {
            mask.record(cb, actor_to_clip);
            copy_pal4_filtered_mask(device, cb, mask.filtered_image(), &readback);
        })?;
        Ok(readback.read_into_vec(len))
    }

    fn create_pal4_world_shadow_mask(
        &self,
        batches: &[Pal4ShadowMaskBatch],
        filter_address: AddressMode,
    ) -> Result<Pal4ShadowMask, Box<dyn std::error::Error>> {
        self.create_pal4_shadow_mask(batches, filter_address, Pal4ShadowReceiver::WorldTriangles)
    }

    fn create_pal4_shadow_mask(
        &self,
        batches: &[Pal4ShadowMaskBatch],
        filter_address: AddressMode,
        receiver: Pal4ShadowReceiver,
    ) -> Result<Pal4ShadowMask, Box<dyn std::error::Error>> {
        let meshes = Pal4ShadowMaskMesh::upload_batches(
            batches,
            &self.device,
            &self._allocator,
            &self.runner,
        )?;
        Pal4ShadowMask::new(
            self.device.clone(),
            self.instance.vk_instance(),
            self.physical_device,
            &self._allocator,
            meshes,
            vk_address(filter_address),
            receiver,
        )
    }
}

fn copy_pal4_filtered_mask(
    device: &Device,
    cb: vk::CommandBuffer,
    image: vk::Image,
    readback: &Buffer,
) {
    let barrier = vk::ImageMemoryBarrier::default()
        .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)
        .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
        .old_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
        .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(
            vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1),
        );
    device.cmd_pipeline_barrier(
        cb,
        vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT,
        vk::PipelineStageFlags::TRANSFER,
        vk::DependencyFlags::empty(),
        &[],
        &[],
        &[barrier],
    );
    let copy = vk::BufferImageCopy::default()
        .image_subresource(
            vk::ImageSubresourceLayers::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .layer_count(1),
        )
        .image_extent(vk::Extent3D {
            width: FILTERED_EXTENT.width,
            height: FILTERED_EXTENT.height,
            depth: 1,
        });
    unsafe {
        device.vk_device().cmd_copy_image_to_buffer(
            cb,
            image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            readback.vk_buffer(),
            &[copy],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendering::vulkan::{pal4_shadow_filter::Pal4ShadowFilter, texture::VulkanTexture};

    fn render_ui_frame(
        host: &HeadlessSceneRenderer,
        imgui: &mut super::super::imgui::ImguiRenderer,
        frame: crate::imgui::ImguiFrame,
    ) -> crate::rendering::CapturedFrame {
        host.runner
            .run_commands_one_shot(|device, &cb| {
                let clear = [
                    vk::ClearValue {
                        color: vk::ClearColorValue {
                            float32: [0., 0., 0., 1.],
                        },
                    },
                    vk::ClearValue {
                        depth_stencil: vk::ClearDepthStencilValue {
                            depth: 1.,
                            stencil: 0,
                        },
                    },
                ];
                let begin = vk::RenderPassBeginInfo::default()
                    .render_pass(host.render_pass.vk_render_pass())
                    .framebuffer(host.framebuffer)
                    .render_area(vk::Rect2D::default().extent(host.extent))
                    .clear_values(&clear);
                device.cmd_begin_render_pass(cb, &begin, vk::SubpassContents::INLINE);
                imgui.record_command_buffer(frame, cb).unwrap();
                device.cmd_end_render_pass(cb);
            })
            .unwrap();
        let color = &host.readback_target().color;
        super::super::readback::capture_color_image(
            &host.device,
            &host._allocator,
            &host.runner,
            color.vk_image(),
            host.extent,
            color.vk_format(),
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        )
        .unwrap()
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn vulkan_ui_renders_special_blends_in_draw_list_order() {
        use crate::{
            imgui::{ImguiContext, ImguiUiSurface, TextureResolver},
            ui::{UiBlendMode, UiDrawLayer, UiRect, UiSprite, UiSurface, UiTextureId},
        };

        struct Sprites([imgui::TextureId; 2]);
        impl TextureResolver for Sprites {
            fn resolve(&mut self, id: i64) -> Option<imgui::TextureId> {
                self.0.get(usize::try_from(id).ok()?).copied()
            }
        }

        let host = HeadlessSceneRenderer::try_new(64, 64).expect("Vulkan device required");
        let context = ImguiContext::new_headless();
        {
            let mut context = context.context_mut();
            context.set_ini_filename(None);
            context.io_mut().display_size = [64., 64.];
            context.fonts().clear();
        }
        let mut imgui = super::super::imgui::ImguiRenderer::new(
            host._allocator.clone(),
            host.runner.clone(),
            host.render_pass.vk_render_pass(),
            host.descriptors.clone(),
            &context,
        )
        .unwrap();
        let textures = [[255; 4], [255, 255, 255, 0]].map(|rgba| {
            VulkanTexture::from_base_level(
                &rgba,
                [1; 2],
                &host.device,
                &host._allocator,
                &host.runner,
            )
            .unwrap()
        });
        let mut sprites = Sprites(textures.each_ref().map(|texture| {
            imgui.upsert_texture(
                None,
                host.descriptors
                    .try_create_texture_descriptor_set(texture)
                    .unwrap(),
            )
        }));
        let white = UiSprite::new(UiTextureId(0), [0., 0., 1., 1.]);
        let transparent = UiSprite::new(UiTextureId(1), [0., 0., 1., 1.]);
        let red = [1., 0., 0., 1.];
        let green = [0., 1., 0., 1.];
        let blue = [0., 0., 1., 1.];
        let yellow = [1., 1., 0., 1.];
        let frame = context.draw_ui(1. / 60., |ui| {
            // Submitted first but sorted after the window. This draw list has
            // only markers, so it must work without ImGui vertices or indices.
            {
                let surface =
                    ImguiUiSurface::new(ui, None, Some(&mut sprites), UiDrawLayer::Foreground, 1.);
                for (x, mask) in [(40., white), (52., transparent)] {
                    surface.draw_sprite_blended(
                        white,
                        UiRect::new(x, 40., 12., 16.),
                        yellow,
                        0.,
                        UiBlendMode::Dissolve {
                            threshold: 0.5,
                            mask: Some(mask),
                        },
                    );
                }
            }
            let _padding = ui.push_style_var(imgui::StyleVar::WindowPadding([0.; 2]));
            let _border = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.));
            ui.window("ordered blends")
                .position([0.; 2], imgui::Condition::Always)
                .size([64.; 2], imgui::Condition::Always)
                .title_bar(false)
                .scroll_bar(false)
                .draw_background(false)
                .build(|| {
                    let surface =
                        ImguiUiSurface::new(ui, None, Some(&mut sprites), UiDrawLayer::Window, 1.);
                    surface.draw_rect_filled(UiRect::new(0., 0., 64., 64.), blue, 0.);
                    surface.clip_rect(UiRect::new(4., 4., 24., 24.), &mut || {
                        surface.clip_rect(UiRect::new(6., 6., 16., 16.), &mut || {
                            surface.draw_sprite_blended(
                                white,
                                UiRect::new(0., 0., 28., 28.),
                                red,
                                std::f32::consts::FRAC_PI_2,
                                UiBlendMode::Additive,
                            );
                        });
                        surface.draw_rect_filled(UiRect::new(8., 8., 8., 8.), green, 0.);
                    });
                    surface.draw_sprite_blended(
                        white,
                        UiRect::new(28., 8., 12., 16.),
                        red,
                        0.,
                        UiBlendMode::Cutout(0.5),
                    );
                });
        });
        let frame = render_ui_frame(&host, &mut imgui, frame);
        for (x, y, rgba) in [
            (5, 5, [0, 0, 255, 255]),
            (7, 7, [255, 0, 255, 255]),
            (10, 10, [0, 255, 0, 255]),
            (32, 16, [255, 0, 0, 255]),
            (46, 46, [255, 255, 0, 255]),
            (56, 46, [0, 0, 255, 255]),
        ] {
            let i = (y * 64 + x) * 4;
            assert_eq!(&frame.rgba[i..i + 4], rgba, "pixel ({x}, {y})");
        }
        // Release descriptor sets before dropping the image views they reference.
        drop(imgui);
    }

    fn textured_quad(factory: &dyn ComponentFactory, name: &str) -> ComRc<IScene> {
        use crate::math::Vec3;
        use crate::rendering::{
            BlendMode, CullMode, DepthMode, SimpleMaterialDef, TEXTURED_NO_LIGHT_PROGRAM,
            VertexBuffer, VertexComponents,
        };
        use crate::scene::{CoreEntity, IEntityExt};

        let scene = CoreScene::create();
        {
            let mut camera = scene.camera_mut();
            camera.set_aspect(1.);
            camera.set_orthographic(20.);
            camera
                .transform_mut()
                .set_position(&Vec3::new(0., 0., 20.))
                .look_at(&Vec3::new(0., 0., 0.));
        }
        let entity = CoreEntity::create(name.into(), true);
        let mut vertices = VertexBuffer::new(TEXTURED_NO_LIGHT_PROGRAM.vertex_components, 4);
        for (index, (position, texcoord)) in [
            ([-9., -9., 0.], [0., 0.]),
            ([9., -9., 0.], [1., 0.]),
            ([9., 9., 0.], [1., 1.]),
            ([-9., 9., 0.], [0., 1.]),
        ]
        .into_iter()
        .enumerate()
        {
            vertices.set_component(index, VertexComponents::POSITION, |p: &mut [f32; 3]| {
                *p = position;
            });
            vertices.set_component(index, VertexComponents::TEXCOORD, |uv: &mut [f32; 2]| {
                *uv = texcoord;
            });
        }
        let material = SimpleMaterialDef::create_with_image(
            name,
            Some(image::RgbaImage::from_pixel(4, 4, image::Rgba([255; 4]))),
        )
        .with_blend(BlendMode::Opaque)
        .with_depth(DepthMode::Disabled)
        .with_cull(CullMode::None);
        let object = factory
            .try_create_render_object(vertices, vec![0, 1, 2, 0, 2, 3], &material, false)
            .unwrap();
        entity.set_rendering_component(Some(Rc::new(
            factory.create_rendering_component(vec![object]),
        )));
        scene.add_entity(entity);
        scene.update(0.);
        scene
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn factory_reports_final_and_rollover_upload_failures() {
        use crate::rendering::{UploadBatchError, UploadBatchGuard};

        for rollover in [false, true] {
            let mut renderer =
                HeadlessSceneRenderer::try_new(4, 4).expect("Vulkan device required");
            let factory = renderer.factory();
            let outer = UploadBatchGuard::try_new(&factory).unwrap();
            let inner = UploadBatchGuard::try_new(&factory).unwrap();
            renderer
                .runner
                .fail_next_batch_submit(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY);
            if rollover {
                renderer.runner.force_batch_rollover_on_next_upload();
            }
            let _buffer = Buffer::new_device_buffer_with_data(
                &renderer._allocator,
                super::super::buffer::BufferType::Vertex,
                &[0u32; 4],
                &renderer.runner,
            )
            .unwrap();
            assert_eq!(inner.finish().is_err(), rollover);
            let error =
                UploadBatchError::Finish(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY.to_string());
            assert_eq!(outer.finish(), Err(error.clone()));
            assert!(matches!(
                UploadBatchGuard::try_new(&factory),
                Err(UploadBatchError::Begin(_))
            ));
            assert!(matches!(
                renderer.try_render_scene_rgba(&CoreScene::create(), [0.; 4]),
                Err(FramePlanError::UploadBatch(found)) if found == error
            ));
            let material = crate::rendering::MaterialDef::builder(
                &crate::rendering::TEXTURED_NO_LIGHT_PROGRAM,
            )
            .build();
            let result = renderer.factory.try_get_or_create_material(&material);
            assert!(matches!(result, Err(found) if found.downcast_ref() == Some(&error)));
        }
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn rejected_final_upload_batch_can_resume_on_the_same_renderer() {
        use crate::rendering::{UploadBatchError, UploadBatchGuard};

        let mut renderer = HeadlessSceneRenderer::try_new(4, 4).unwrap();
        let factory = renderer.factory();
        let batch = UploadBatchGuard::try_new(&factory).unwrap();
        let scene = textured_quad(factory.as_ref(), "upload retry");
        assert!(matches!(
            renderer.try_render_scene_rgba(&scene, [0.; 4]),
            Err(FramePlanError::UploadBatch(UploadBatchError::StillOpen))
        ));
        renderer.runner.reject_next_batch_queue_submit();
        assert!(matches!(batch.finish(), Err(UploadBatchError::Finish(_))));
        assert_eq!(
            renderer.runner.check_upload_batches(),
            Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)
        );
        let pixels = renderer.try_render_scene_rgba(&scene, [0.; 4]).unwrap();
        assert!(
            pixels.chunks_exact(4).any(|pixel| pixel == [255; 4]),
            "{pixels:?}"
        );
        assert!(renderer.runner.check_upload_batches().is_ok());
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn checked_material_reports_texture_upload_failure_without_losing_pixels() {
        use crate::rendering::SimpleMaterialDef;

        let renderer = HeadlessSceneRenderer::try_new(4, 4).expect("Vulkan device required");
        let invalid = SimpleMaterialDef::create_with_image(
            "test.material-invalid-texture",
            Some(image::RgbaImage::new(0, 1)),
        );
        for _ in 0..2 {
            let error = renderer
                .factory
                .try_get_or_create_material(&invalid)
                .unwrap_err();
            assert!(
                error.to_string().contains("texture extent must be nonzero"),
                "{error}"
            );
        }
        let valid = SimpleMaterialDef::create_with_image(
            "test.material-valid-texture",
            Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4]))),
        );
        assert!(renderer.factory.try_get_or_create_material(&valid).is_ok());
        let vertices =
            crate::rendering::VertexBuffer::new(invalid.program_spec().desc().vertex_components, 3);
        let result =
            renderer
                .factory
                .try_create_render_object(vertices, vec![0, 1, 2], &invalid, false);
        assert!(
            matches!(result, Err(error) if error.to_string().contains("texture extent must be nonzero"))
        );
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn failed_pipeline_recording_is_reported_and_can_be_retried() {
        let mut renderer = HeadlessSceneRenderer::try_new(4, 4).unwrap();
        let scene = textured_quad(renderer.factory().as_ref(), "pipeline retry");
        renderer
            .pipelines
            .fail_next_creation(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY);
        assert_eq!(
            renderer
                .try_render_scene_rgba(&scene, [0.; 4])
                .expect_err("the visible quad must reach pipeline creation"),
            FramePlanError::BackendRecording(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY.to_string())
        );
        let pixels = renderer.try_render_scene_rgba(&scene, [0.; 4]).unwrap();
        assert!(
            pixels.chunks_exact(4).any(|pixel| pixel == [255; 4]),
            "{pixels:?}"
        );
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn standalone_allocations_keep_the_vulkan_device_alive_after_renderer_drop() {
        let renderer = HeadlessSceneRenderer::try_new(4, 4).expect("Vulkan device required");
        let device = Rc::downgrade(&renderer.device);
        let buffer_owner = Rc::downgrade(&renderer._allocator);
        let mut buffer =
            Buffer::new_staging_buffer_with_data(&renderer._allocator, &[1u8, 2, 3, 4]).unwrap();
        let (image, image_owner) = {
            let allocator = DeviceAllocator::new(renderer.device.clone()).unwrap();
            (
                Image::new_color_image(&allocator, 1, 1, 1).unwrap(),
                Rc::downgrade(&allocator),
            )
        };

        drop(renderer);
        assert!(buffer_owner.upgrade().is_some());
        assert_eq!(buffer.read_into_vec(4), [1, 2, 3, 4]);
        drop(buffer);
        assert!(buffer_owner.upgrade().is_none());
        assert!(device.upgrade().is_some() && image_owner.upgrade().is_some());
        drop(image);
        assert!(image_owner.upgrade().is_none() && device.upgrade().is_none());
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn draw_lowering_rejects_foreign_meshes_and_texture_bindings() {
        use crate::rendering::{
            DrawResourceError, MaterialDef, RenderObjectHandle, TEXTURED_NO_LIGHT_PROGRAM,
            VertexBuffer,
        };
        use crate::scene::{CoreEntity, IEntityExt};

        let mut renderer = HeadlessSceneRenderer::try_new(4, 4).expect("Vulkan device required");
        let foreign = HeadlessSceneRenderer::try_new(4, 4).expect("second Vulkan device required");
        let factory = renderer.factory();
        let material = MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM).build();
        let mesh = |factory: &dyn ComponentFactory| {
            factory.create_render_object(
                VertexBuffer::new(TEXTURED_NO_LIGHT_PROGRAM.vertex_components, 3),
                vec![0, 1, 2],
                &material,
                false,
            )
        };
        let scene = CoreScene::create();
        let entity = CoreEntity::create("mixed ownership".into(), true);
        scene.add_entity(entity.clone());
        let attach = |objects| {
            entity.set_rendering_component(Some(Rc::new(
                factory.create_rendering_component(objects),
            )));
            scene.update(0.);
        };
        attach(vec![
            mesh(factory.as_ref()),
            mesh(foreign.factory().as_ref()),
        ]);
        assert!(matches!(
            renderer.try_render_scene_rgba(&scene, [0.; 4]),
            Err(FramePlanError::DrawResource(
                DrawResourceError::WrongOwner { entity_index: 0 }
            ))
        ));
        let erased =
            RenderObjectHandle::from_dyn(mesh(factory.as_ref()).as_vulkan().unwrap().clone());
        attach(vec![erased]);
        assert!(matches!(
            renderer.try_render_scene_rgba(&scene, [0.; 4]),
            Err(FramePlanError::DrawResource(
                DrawResourceError::WrongBackend { entity_index: 0 }
            ))
        ));
        attach(vec![mesh(factory.as_ref())]);
        assert!(renderer.try_render_scene_rgba(&scene, [0.; 4]).is_ok());

        let texture = VulkanTexture::from_buffer(
            &[255; 4],
            0,
            1,
            1,
            &foreign.device,
            &foreign._allocator,
            &foreign.runner,
        )
        .unwrap();
        let error = renderer
            .descriptors
            .try_create_texture_descriptor_set(&texture)
            .unwrap_err();
        assert!(error.to_string().contains("another Vulkan device"));
        let set = foreign
            .descriptors
            .try_create_texture_descriptor_set(&texture)
            .unwrap();
        foreign.descriptors.free_texture_descriptor_set(set);

        for (allocator, runner) in [
            (&foreign._allocator, &renderer.runner),
            (&renderer._allocator, &foreign.runner),
        ] {
            let result =
                VulkanTexture::from_buffer(&[255; 4], 0, 1, 1, &renderer.device, allocator, runner);
            assert!(
                matches!(result, Err(error) if error.to_string().contains("another Vulkan device"))
            );
        }
        let result = Buffer::new_device_buffer_with_data(
            &foreign._allocator,
            super::super::buffer::BufferType::Vertex,
            &[0u32; 4],
            &renderer.runner,
        );
        assert!(
            matches!(result, Err(error) if error.to_string().contains("another Vulkan device"))
        );
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn glyph_atlas_page_keeps_its_texture_id_across_subregion_uploads() {
        use std::cell::RefCell;

        use super::super::{glyph_atlas::VulkanGlyphAtlasPage, imgui::ImguiRenderer};
        use crate::rendering::GlyphAtlasPage;

        let renderer = HeadlessSceneRenderer::try_new(4, 4).expect("Vulkan device required");
        let context = crate::imgui::ImguiContext::new_headless();
        let imgui = ImguiRenderer::new(
            renderer._allocator.clone(),
            renderer.runner.clone(),
            renderer.render_pass.vk_render_pass(),
            renderer.descriptors.clone(),
            &context,
        )
        .unwrap();
        let mut page = VulkanGlyphAtlasPage::new(
            [16, 16],
            Rc::new(RefCell::new(imgui)),
            &renderer.descriptors,
            renderer._allocator.clone(),
            renderer.runner.clone(),
        )
        .unwrap();
        let id = page.texture_id();

        page.upload([0, 0], [3, 2], &[0, 64, 0, 0, 255, 0]).unwrap();
        page.upload([13, 14], [3, 2], &[0, 255, 0, 0, 64, 0])
            .unwrap();
        assert!(page.upload([14, 14], [3, 2], &[0; 6]).is_err());
        assert_eq!(page.texture_id(), id);
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn glyph_atlas_positioned_text_works_without_a_baked_cjk_font() {
        use std::cell::RefCell;

        use imgui::{Condition, DrawCmd, MouseButton};

        let renderer = HeadlessSceneRenderer::try_new(64, 64).expect("Vulkan device required");
        let context = crate::imgui::ImguiContext::new_headless_minimal_atlas();
        context.context_mut().io_mut().display_size = [64., 64.];
        let imgui = super::super::imgui::ImguiRenderer::new(
            renderer._allocator.clone(),
            renderer.runner.clone(),
            renderer.render_pass.vk_render_pass(),
            renderer.descriptors.clone(),
            &context,
        )
        .unwrap();
        {
            let mut context = context.context_mut();
            let pixels = context.fonts().build_rgba32_texture();
            assert!(
                pixels.width <= 2048,
                "minimal atlas width: {}",
                pixels.width
            );
        }
        let glyph_uploads = imgui.glyph_uploads().clone();
        let imgui = Rc::new(RefCell::new(imgui));
        let factory = VulkanComponentFactory::new(
            renderer.instance.clone(),
            renderer.physical_device,
            renderer.device.clone(),
            &renderer._allocator,
            &renderer.descriptors,
            &Arc::new(DynamicUniformBufferManager::new(
                renderer
                    .instance
                    .get_physical_device_properties(renderer.physical_device)
                    .limits
                    .min_uniform_buffer_offset_alignment,
            )),
            &renderer.runner,
            imgui.clone(),
        );
        context.enable_cached_text(Rc::new(factory));
        let counter = |name| {
            crate::perf::snapshot()
                .into_iter()
                .find_map(|(key, metric)| match metric {
                    crate::perf::MetricSnapshot::Counter { total, .. } if key == name => {
                        Some(total)
                    }
                    _ => None,
                })
                .unwrap_or(0)
        };
        let frame = context.draw_ui(1. / 60., |ui| {
            assert!(unsafe {
                imgui::sys::ImFont_FindGlyphNoFallback(imgui::sys::igGetFont(), '永' as u32)
                    .is_null()
            });
            assert_eq!(
                context
                    .measure_cached_text(ui.current_font().id(), 18., 1., "永国")
                    .unwrap()[1],
                36.
            );
            let layer = crate::imgui::PositionedDrawLayer::Foreground;
            layer
                .draw_list(ui)
                .add_rect([0., 0.], [80., 80.], [0., 0., 0., 1.])
                .filled(true)
                .build();
            ui.get_background_draw_list()
                .with_clip_rect([100., 100.], [110., 110.], || {
                    assert!(context.draw_cached_text(
                        ui,
                        layer,
                        [0., 0.],
                        18.,
                        1.,
                        [1.; 4],
                        "永国"
                    ));
                });
            // Unmapped codepoints resolve to the replacement glyph rather than
            // rejecting the run back to the legacy path.
            assert!(context.draw_cached_text(ui, layer, [32., 0.], 18., 0., [1.; 4], "\u{10ffff}"));
            assert!(matches!(
                glyph_uploads.prepare_uploads_for_render(),
                Err(crate::rendering::UploadBatchError::StillOpen)
            ));
            renderer.runner.prepare_uploads_for_render().unwrap();
        });
        glyph_uploads.prepare_uploads_for_render().unwrap();
        let pixels = render_ui_frame(&renderer, &mut imgui.borrow_mut(), frame);
        for (x, y, label) in [
            (0, 0, "first CJK glyph"),
            (0, 18, "wrapped CJK glyph"),
            (32, 0, "replacement glyph"),
        ] {
            let has_ink = (y..y + 18).any(|row| {
                (x..x + 24).any(|col| {
                    let i = (row * pixels.width as usize + col) * 4;
                    pixels.rgba[i] > 32
                })
            });
            assert!(has_ink, "expected visible {label} in the Vulkan readback");
        }
        if crate::perf::enabled() {
            assert_eq!(counter("ui.glyph_upload_submissions"), 1);
            assert_eq!(counter("ui.glyph_unavailable_replacements"), 1);
            assert!(crate::perf::snapshot().iter().any(|(key, metric)| {
                *key == "ui.glyph_atlas_texel_bytes"
                    && matches!(
                        metric,
                        crate::perf::MetricSnapshot::Gauge { last: 262_144, .. }
                    )
            }));
        }
        let glyph_texture = {
            let mut imgui = context.context_mut();
            let draw = imgui.render();
            let mut lists = draw.draw_lists();
            let list = lists.next().unwrap();
            let vertices = list.vtx_buffer();
            assert!(lists.next().is_none());
            assert_eq!(vertices.len(), 16);
            let first = vertices[4].pos;
            let second = vertices[8].pos;
            assert!(second[1] - first[1] > 12., "{first:?} -> {second:?}");
            match list.commands().nth(1).unwrap() {
                DrawCmd::Elements { cmd_params, .. } => cmd_params.texture_id,
                _ => panic!("expected cached glyph draw command"),
            }
        };

        context.context_mut().io_mut().display_size = [320., 240.];
        let glyph_count = |list: &imgui::DrawList| -> usize {
            list.commands()
                .filter_map(|command| match command {
                    DrawCmd::Elements { count, cmd_params }
                        if cmd_params.texture_id == glyph_texture =>
                    {
                        Some(count / 6)
                    }
                    _ => None,
                })
                .sum()
        };
        let mut checked = false;
        let mut show = |mouse, click, second_label| {
            {
                let mut ctx = context.context_mut();
                let io = ctx.io_mut();
                io.add_mouse_pos_event(mouse);
                if let Some(down) = click {
                    io.add_mouse_button_event(MouseButton::Left, down);
                }
            }
            let (mut button, mut combo) = ([0.; 2], [0.; 2]);
            let mut checkbox_label = [0.; 2];
            let (mut pressed, mut opened) = (false, false);
            let _frame = context.draw_ui(1. / 60., |ui| {
                ui.window("cached_widgets")
                    .position([10., 10.], Condition::Always)
                    .size([200., 220.], Condition::Always)
                    .title_bar(false)
                    .build(|| {
                        let widgets = crate::imgui::CachedWidgets::new(&context, ui);
                        widgets.text("永");
                        widgets.button("first", "国");
                        pressed = widgets.button("second", second_label);
                        let [x, y] = ui.item_rect_min();
                        button = [x + 6., y + 6.];
                        widgets.checkbox("永国##toggle", &mut checked);
                        let [right, bottom] = ui.item_rect_max();
                        checkbox_label = [right - 3., bottom - 3.];
                        ui.set_next_item_width(120.);
                        opened = widgets
                            .combo("pick", "永国", || {
                                widgets.selectable("row", "国", true);
                            })
                            .is_some();
                        let [x, y] = ui.item_rect_min();
                        combo = [x + 6., y + 6.];
                    });
            });
            let mut ctx = context.context_mut();
            let counts: Vec<_> = ctx.render().draw_lists().map(glyph_count).collect();
            assert_eq!(
                counts[0], 7,
                "cached labels must paint on the parent window: {mouse:?}, {click:?}, {checkbox_label:?}"
            );
            (
                button,
                combo,
                pressed,
                opened,
                counts,
                checkbox_label,
                checked,
            )
        };
        let (button, combo, _, _, _, checkbox_label, _) = show([0., 0.], None, "国");
        let after_cold_widgets = counter("ui.glyph_upload_submissions");
        assert!(!show(button, Some(true), "国").2);
        assert_eq!(counter("ui.glyph_upload_submissions"), after_cold_widgets);
        assert!(show(button, Some(false), "永").2);
        assert!(!show(checkbox_label, Some(true), "永").6);
        assert!(show(checkbox_label, Some(false), "永").6);
        show(combo, Some(true), "永");
        show(combo, Some(false), "永");
        let (_, _, _, opened, counts, _, _) = show(combo, None, "永");
        assert!(opened);
        assert_eq!(counts, [7, 1], "popup labels must stay on the popup list");
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn preview_target_rejects_invalid_extents_and_preserves_its_ui_handle() {
        use std::cell::RefCell;

        use crate::rendering::RenderTargetError;

        let renderer = HeadlessSceneRenderer::try_new(4, 4).expect("Vulkan device required");
        assert!(!renderer.factory.supports_preview_targets());
        assert!(matches!(
            renderer.factory.try_create_preview_target(4, 4),
            Err(RenderTargetError::Unsupported)
        ));
        let context = crate::imgui::ImguiContext::new_headless();
        let imgui = super::super::imgui::ImguiRenderer::new(
            renderer._allocator.clone(),
            renderer.runner.clone(),
            renderer.render_pass.vk_render_pass(),
            renderer.descriptors.clone(),
            &context,
        )
        .unwrap();
        let factory = VulkanComponentFactory::new(
            renderer.instance.clone(),
            renderer.physical_device,
            renderer.device.clone(),
            &renderer._allocator,
            &renderer.descriptors,
            &Arc::new(DynamicUniformBufferManager::new(
                renderer
                    .instance
                    .get_physical_device_properties(renderer.physical_device)
                    .limits
                    .min_uniform_buffer_offset_alignment,
            )),
            &renderer.runner,
            Rc::new(RefCell::new(imgui)),
        );
        assert!(factory.supports_preview_targets());
        assert!(matches!(
            factory.try_create_preview_target(0, 4),
            Err(RenderTargetError::InvalidExtent {
                width: 0,
                height: 4
            })
        ));

        let mut target = factory.try_create_preview_target(4, 4).unwrap();
        let id = target.imgui_texture_id();
        let other = HeadlessSceneRenderer::try_new(4, 4).expect("second Vulkan device required");
        let vulkan_target = target.as_vulkan_mut().unwrap();
        assert!(vulkan_target.check_owner(&renderer.runner).is_ok());
        assert!(matches!(
            vulkan_target.check_owner(&other.runner),
            Err(RenderTargetError::WrongDevice)
        ));
        let foreign_runner = Rc::new(AdhocCommandRunner::new(
            renderer.device.clone(),
            renderer.runner.command_pool(),
            renderer.runner.queue(),
        ));
        assert!(matches!(
            vulkan_target.check_owner(&foreign_runner),
            Err(RenderTargetError::WrongOwner)
        ));
        let image = vulkan_target.color_image();

        assert!(matches!(
            target.try_resize(4, u32::MAX),
            Err(RenderTargetError::InvalidExtent {
                width: 4,
                height: u32::MAX
            })
        ));
        assert_eq!(target.extent(), (4, 4));
        assert_eq!(target.imgui_texture_id(), id);
        assert_eq!(target.as_vulkan_mut().unwrap().color_image(), image);

        target.try_resize(8, 6).unwrap();
        assert_eq!(target.extent(), (8, 6));
        assert_eq!(target.imgui_texture_id(), id);
        assert_ne!(target.as_vulkan_mut().unwrap().color_image(), image);
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn program_preparation_distinguishes_unsupported_from_invalid_artifacts() {
        use crate::rendering::{
            ProgramDesc, ProgramError, ProgramSupport, TEXTURED_NO_LIGHT_PROGRAM,
            VulkanProgramArtifacts,
        };

        static UNSUPPORTED: ProgramDesc = ProgramDesc {
            id: "test.unsupported",
            vulkan: VulkanProgramArtifacts::Unsupported,
            ..TEXTURED_NO_LIGHT_PROGRAM
        };
        static INVALID: ProgramDesc = ProgramDesc {
            id: TEXTURED_NO_LIGHT_PROGRAM.id,
            vulkan: VulkanProgramArtifacts::Spirv {
                vert: &[],
                frag: &[],
            },
            ..TEXTURED_NO_LIGHT_PROGRAM
        };
        let renderer = HeadlessSceneRenderer::try_new(4, 4).expect("Vulkan device required");
        let factory = renderer.factory();
        assert!(matches!(
            factory.try_prepare_program((&UNSUPPORTED).into()),
            Err(ProgramError::Unsupported("test.unsupported"))
        ));
        assert_eq!(factory.program_support(&INVALID), ProgramSupport::Native);
        assert!(matches!(
            factory.try_prepare_program((&INVALID).into()),
            Err(ProgramError::CreationFailed { .. })
        ));
        assert_eq!(
            factory
                .try_prepare_program((&TEXTURED_NO_LIGHT_PROGRAM).into())
                .unwrap(),
            ProgramSupport::Native
        );
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn frame_history_gpu_blends_newest_first_and_releases_on_stop() {
        use crate::rendering::{CustomFullscreenEffect, FullscreenSource};

        let mut renderer = HeadlessSceneRenderer::try_new(4, 2).expect("Vulkan device required");
        let mut pass = renderer.fullscreen_fixture_pass();
        let mut effect = CustomFullscreenEffect::frame_history();
        let draw = |renderer: &mut HeadlessSceneRenderer,
                    pass: &mut BloomPass,
                    mut effect: CustomFullscreenEffect,
                    dt,
                    color| {
            let FullscreenSource::History(history) = &mut effect.source else {
                unreachable!()
            };
            history.delta_sec = dt;
            assert!(pass.prepare_history(
                Some(history),
                &renderer._allocator,
                renderer.readback_target().color.vk_format(),
                renderer.extent
            ));
            renderer.render_fullscreen_fixture_frame(pass, effect, [color; 2])
        };
        let red = [1., 0., 0., 1.];
        let green = [0., 1., 0., 1.];
        let blue = [0., 0., 1., 1.];
        let dt = 1. / 30.;
        let at = |pixels: Vec<u8>, rgb: [u8; 3]| {
            for px in pixels.chunks_exact(4) {
                assert!(
                    px.iter().zip(rgb).all(|(a, b)| a.abs_diff(b) <= 1),
                    "expected {rgb:?}, got {px:?}"
                );
            }
        };
        at(
            draw(&mut renderer, &mut pass, effect.clone(), dt / 2., green),
            [0, 0, 0],
        );
        at(
            draw(&mut renderer, &mut pass, effect.clone(), dt / 2., red),
            [255, 0, 0],
        );
        at(
            draw(&mut renderer, &mut pass, effect.clone(), dt * 4.5, blue),
            [229, 0, 26],
        );
        at(
            draw(&mut renderer, &mut pass, effect.clone(), dt / 2., green),
            [229, 0, 26],
        );
        for _ in 0..10 {
            draw(&mut renderer, &mut pass, effect.clone(), dt, green);
        }
        at(
            draw(&mut renderer, &mut pass, effect.clone(), 0., red),
            [0, 255, 0],
        );
        assert!(!pass.prepare_history(
            None,
            &renderer._allocator,
            renderer.readback_target().color.vk_format(),
            renderer.extent
        ));
        at(
            draw(&mut renderer, &mut pass, effect.clone(), dt / 2., red),
            [0, 0, 0],
        );
        effect = CustomFullscreenEffect::frame_history();
        at(
            draw(&mut renderer, &mut pass, effect.clone(), dt / 2., blue),
            [0, 0, 0],
        );
        let mut recreated = renderer.fullscreen_fixture_pass();
        at(
            draw(&mut renderer, &mut recreated, effect, dt / 2., green),
            [0, 0, 0],
        );
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn pal4_shadow_mask_rasterizes_graded_alpha_and_depth_before_filtering() {
        use crate::rendering::{FilterMode, MipmapMode, Pal4ShadowMaskVertex, SamplerDef};

        let renderer = HeadlessSceneRenderer::try_new(32, 32).expect("Vulkan device required");
        let batch = |radius, z, texture| {
            let vertices = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]].map(|[x, y]| {
                Pal4ShadowMaskVertex {
                    position: [x * radius, y * radius, 0.0],
                    uv: [(x + 1.0) * 0.5, 0.5],
                }
            });
            let mut model = Mat44::new_identity();
            model[2][3] = z;
            Pal4ShadowMaskBatch {
                vertices: Rc::from(vertices),
                indices: vec![0, 1, 2, 0, 2, 3],
                texture,
                sampler: SamplerDef {
                    mag_filter: FilterMode::Nearest,
                    min_filter: FilterMode::Nearest,
                    mipmap_mode: MipmapMode::Disabled,
                    anisotropy: false,
                    ..SamplerDef::default()
                },
                model,
            }
        };
        let color =
            image::RgbaImage::from_raw(2, 1, vec![237, 55, 60, 0, 255, 18, 123, 128]).unwrap();
        let bytes = renderer
            .render_pal4_world_shadow_mask(
                &[batch(0.9, 0., Some(Rc::new(color))), batch(0.5, 0.5, None)],
                &Mat44::new_identity(),
                AddressMode::Clamp,
            )
            .unwrap();
        for (x, y, expected) in [
            (12, 1, [0, 0, 0, 255]),        // Untouched white source.
            (5, 16, [0, 0, 0, 255]),        // Zero-alpha front with no rear.
            (11, 16, [255, 255, 255, 0]),   // Zero-alpha front must not write depth.
            (21, 16, [128, 128, 128, 191]), // Alpha blended front rejects the rear.
        ] {
            let offset = (y * 32 + x) * 4;
            assert_eq!(bytes[offset..offset + 4], expected, "mask pixel ({x}, {y})");
        }
    }
    #[test]
    #[ignore = "requires a Vulkan device"]
    fn pal4_shadow_filter_handles_both_receivers_and_independent_outputs() {
        let renderer = HeadlessSceneRenderer::try_new(32, 32).expect("Vulkan device required");
        let center = [(8, 10), (21, 17)];
        let rgba = [[255u8, 128, 0, 64], [0, 64, 255, 128]];
        let textures = std::array::from_fn::<_, 2, _>(|i| {
            let mut input = vec![0; 64 * 64 * 4];
            if i == 1 {
                for alpha in input.iter_mut().skip(3).step_by(4) {
                    *alpha = 255;
                }
            }
            let (cx, cy) = center[i];
            for y in cy * 2..cy * 2 + 2 {
                for x in cx * 2..cx * 2 + 2 {
                    let start = (y * 64 + x) * 4;
                    input[start..start + 4].copy_from_slice(&rgba[i]);
                }
            }
            if i == 1 {
                for channel in &mut input {
                    *channel = 255 - *channel;
                }
            }
            VulkanTexture::from_buffer(
                &input,
                0,
                64,
                64,
                &renderer.device,
                &renderer._allocator,
                &renderer.runner,
            )
            .unwrap()
        });
        let filters = std::array::from_fn::<_, 2, _>(|i| {
            let receiver = if i == 0 {
                Pal4ShadowReceiver::Projected
            } else {
                Pal4ShadowReceiver::WorldTriangles
            };
            Pal4ShadowFilter::new(
                renderer.device.clone(),
                &renderer._allocator,
                textures[i].image_view().vk_image_view(),
                vk::SamplerAddressMode::CLAMP_TO_EDGE,
                receiver,
            )
            .unwrap()
        });
        assert_ne!(filters[0].filtered_view(), filters[1].filtered_view());
        let readbacks = filters
            .each_ref()
            .map(|_| Buffer::new_staging_dst(&renderer._allocator, 32 * 32 * 4).unwrap());
        renderer
            .runner
            .run_commands_one_shot(|device, &cb| {
                // Re-record into the same targets, then read both results only
                // after both filters complete.
                for _ in 0..2 {
                    for filter in &filters {
                        filter.record(cb);
                    }
                }
                for (filter, readback) in filters.iter().zip(&readbacks) {
                    copy_pal4_filtered_mask(device, cb, filter.filtered_image(), readback);
                }
            })
            .unwrap();

        // Two half-texel blur pairs form a separable five-tap binomial
        // kernel, with rounding after each RGBA8 raster write.
        let kernel = [1u32, 4, 6, 4, 1];
        for (i, mut readback) in readbacks.into_iter().enumerate() {
            let (cx, cy) = center[i];
            let pixels = readback.read_into_vec(32 * 32 * 4);
            for (p, pixel) in pixels.chunks_exact(4).enumerate() {
                let weight = match ((p % 32).abs_diff(cx), (p / 32).abs_diff(cy)) {
                    (x @ 0..=2, y @ 0..=2) => kernel[2 - x] * kernel[2 - y],
                    _ => 0,
                };
                for (channel, &actual) in pixel.iter().enumerate() {
                    let baseline: u8 = if i == 1 && channel == 3 { 255 } else { 0 };
                    let impulse = rgba[i][channel];
                    let expected =
                        ((u32::from(baseline) * (256 - weight) + u32::from(impulse) * weight + 128)
                            / 256) as u8;
                    let tolerance = u8::from(weight != 0 && impulse != baseline) * 2;
                    assert!(
                        actual.abs_diff(expected) <= tolerance,
                        "mask {i}, pixel {p}, channel {channel}: got {actual}, expected {expected}"
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn pal4_projected_mask_adjustment_preserves_the_filtered_mask_and_adds_the_retail_ramp() {
        use super::super::pal4_shadow_filter::ProjectedMaskLevels;

        let renderer = HeadlessSceneRenderer::try_new(32, 32).expect("Vulkan device required");
        let rgba = [32u8, 80, 120, 200];
        let texture = VulkanTexture::from_buffer(
            &rgba.repeat(64 * 64),
            0,
            64,
            64,
            &renderer.device,
            &renderer._allocator,
            &renderer.runner,
        )
        .unwrap();
        let filter = Pal4ShadowFilter::new(
            renderer.device.clone(),
            &renderer._allocator,
            texture.image_view().vk_image_view(),
            vk::SamplerAddressMode::CLAMP_TO_EDGE,
            Pal4ShadowReceiver::ProjectedAdjusted(ProjectedMaskLevels::new(1., Some((69., 10.)))),
        )
        .unwrap();
        let mut readback = Buffer::new_staging_dst(&renderer._allocator, 32 * 32 * 4).unwrap();
        renderer
            .runner
            .run_commands_one_shot(|device, &cb| {
                filter.record(cb);
                copy_pal4_filtered_mask(device, cb, filter.filtered_image(), &readback);
            })
            .unwrap();
        let pixels = readback.read_into_vec(32 * 32 * 4);
        for (i, pixel) in pixels.chunks_exact(4).enumerate() {
            let level = 127. * (1. - (i / 32) as f32 / 32.) / 255.;
            for (actual, base) in pixel.iter().zip(rgba) {
                let expected = (f32::from(base) + (255. - f32::from(base)) * level).round() as u8;
                assert!(actual.abs_diff(expected) <= 1, "{i}: {pixel:?}, {expected}");
            }
        }
        let background = renderer
            .render_pal4_projected_shadow_mask(
                &[],
                &Mat44::new_identity(),
                AddressMode::Clamp,
                1.,
                None,
            )
            .unwrap();
        assert!(
            background
                .chunks_exact(4)
                .all(|pixel| pixel == [255, 255, 255, 0])
        );
    }

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn pal4_world_shadow_filter_matches_retail_quad_sampling_at_edges() {
        let renderer = HeadlessSceneRenderer::try_new(32, 32).expect("Vulkan device required");
        let inverted: Vec<u8> = (0..64 * 64)
            .map(|i| ((17 * (i % 64) + 37 * (i / 64)) % 256) as u8)
            .collect();
        let source: Vec<u8> = inverted.iter().flat_map(|&v| [255 - v; 4]).collect();
        let texture = VulkanTexture::from_buffer(
            &source,
            0,
            64,
            64,
            &renderer.device,
            &renderer._allocator,
            &renderer.runner,
        )
        .unwrap();
        for (address, wrap) in [
            (vk::SamplerAddressMode::CLAMP_TO_EDGE, false),
            (vk::SamplerAddressMode::REPEAT, true),
        ] {
            let filter = Pal4ShadowFilter::new(
                renderer.device.clone(),
                &renderer._allocator,
                texture.image_view().vk_image_view(),
                address,
                Pal4ShadowReceiver::WorldTriangles,
            )
            .unwrap();
            let mut readback = Buffer::new_staging_dst(&renderer._allocator, 32 * 32 * 4).unwrap();
            renderer
                .runner
                .run_commands_one_shot(|device, &cb| {
                    filter.record(cb);
                    copy_pal4_filtered_mask(device, cb, filter.filtered_image(), &readback);
                })
                .unwrap();

            // The native quads sample at integer pixel centers with UV offsets
            // 1/64, 1/32 and 0, each halfway between four source texels.
            let reference_pass = |input: &[u8], width: i32, stride: i32, start: i32| {
                let address = |i: i32| {
                    if wrap {
                        i.rem_euclid(width)
                    } else {
                        i.clamp(0, width - 1)
                    }
                };
                let texel = |x, y| u16::from(input[(address(y) * width + address(x)) as usize]);
                (0..32 * 32)
                    .map(|i| {
                        let x = stride * (i % 32) + start;
                        let y = stride * (i / 32) + start;
                        let sum =
                            texel(x, y) + texel(x + 1, y) + texel(x, y + 1) + texel(x + 1, y + 1);
                        ((sum + 2) / 4) as u8
                    })
                    .collect::<Vec<_>>()
            };
            let mut expected = reference_pass(&inverted, 64, 2, 0);
            for start in [0, -1, 0, -1] {
                expected = reference_pass(&expected, 32, 1, start);
            }
            let pixels = readback.read_into_vec(32 * 32 * 4);
            for (i, (actual, expected)) in pixels.chunks_exact(4).zip(expected).enumerate() {
                assert!(
                    actual[0].abs_diff(expected) <= 2,
                    "{address:?} texel {i}: got {}, expected {expected}",
                    actual[0]
                );
            }
        }
    }
}
