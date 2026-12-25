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
use crate::math::{Mat44, Rect};
use crate::rendering::{
    AddressMode, BackendCapabilities, ComponentFactory, FrameClocks, FramePlanError,
    Pal4ShadowMaskBatch, Pal4ShadowReceiverVertex, Pal4WorldShadow, ViewPurpose,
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
    color: Image,
    _depth: Image,
    readback: Buffer,
    runner: Rc<AdhocCommandRunner>,
    _allocator: Rc<vk_mem::Allocator>,
    device: Rc<Device>,
    instance: Rc<Instance>,
    physical_device: vk::PhysicalDevice,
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
            pal4_world_shadows: Pal4WorldShadowCache::default(),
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
            instance,
            physical_device: physical,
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
        self.render_scene_with_shadow(scene, clear_color, None)
    }

    fn render_scene_with_shadow(
        &mut self,
        scene: &ComRc<IScene>,
        clear_color: [f32; 4],
        shadow: Option<(&Pal4WorldShadowDraw, &Mat44)>,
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
        );

        self.runner
            .run_commands_one_shot(|device, cb| {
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
                );
                let record_receivers = || {
                    device.cmd_set_viewport(*cb, viewport);
                    self.pal4_world_shadows
                        .record_receivers(0, *cb, &world_to_clip, scissor)
                };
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
                );
                if let Some((shadow, _)) = shadow {
                    device.cmd_set_viewport(*cb, viewport);
                    shadow.record_receivers(*cb, &world_to_clip, scissor);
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
        let mask = self.create_pal4_world_shadow_mask(batches, filter_address)?;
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
            Pal4ShadowReceiver::WorldTriangles,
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
