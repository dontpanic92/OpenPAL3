//! Lazily-allocated 512×512 planar reflection pass for PAL5 `waterX2` planes.
//!
//! Renders opaque and cutout geometry from a camera mirrored across the water
//! plane (`y = water_y`) into a `SHADER_READ_ONLY_OPTIMAL` color target bound
//! at `set = 0, binding = 2` (`waterReflectionMap`). Only allocated when a
//! scene actually draws a reflective water plane, so non-water
//! scenes and other games pay zero memory and zero GPU cost.

use super::allocator::DeviceAllocator;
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
use super::pipeline_manager::PipelineManager;
use super::render_pass::{RenderPass, SceneSplit};
use super::shadow_map::ShadowMap;
use super::uniform_buffers::PerFrameUniformBuffer;

pub const WATER_REFLECTION_SIZE: u32 = 512;

pub(super) fn half_scene_extent(extent: vk::Extent2D) -> vk::Extent2D {
    vk::Extent2D {
        width: (extent.width / 2).max(1),
        height: (extent.height / 2).max(1),
    }
}

pub(super) struct WaterReflectionPass {
    device: Rc<Device>,
    render_pass: RenderPass,
    color_images: Vec<Image>,
    color_views: Vec<ImageView>,
    _depth_images: Vec<Image>,
    _depth_views: Vec<ImageView>,
    framebuffers: Vec<vk::Framebuffer>,
    sampler: vk::Sampler,
    camera_frames: WaterCameraFrames,
    pub(super) extent: vk::Extent2D,
}

pub(super) struct HarborReflectionPass {
    pub reflection: WaterReflectionPass,
    pub sky_camera_frames: WaterCameraFrames,
    pub sun_camera_frames: WaterCameraFrames,
    pub scene_pipelines: PipelineManager,
}

pub(super) struct HarborRefractionPass {
    pub refraction: WaterReflectionPass,
    pub scene_pipelines: PipelineManager,
    pub mask_pipelines: PipelineManager,
    pub snapshots: Vec<HarborRefractionSnapshot>,
}

pub(super) struct HarborRefractionSnapshot {
    pub scene: PipelineManager,
    pub mask: PipelineManager,
    pub resume: RenderPass,
    pub final_layout: vk::ImageLayout,
}

impl HarborRefractionSnapshot {
    pub fn new(
        device: Rc<Device>,
        descriptors: &Rc<DescriptorManager>,
        color_format: vk::Format,
        depth_format: vk::Format,
        extent: vk::Extent2D,
        final_layout: vk::ImageLayout,
    ) -> Result<Self, vk::Result> {
        let render_pass = |split| {
            RenderPass::for_scene_split(
                device.clone(),
                color_format,
                depth_format,
                final_layout,
                split,
            )
        };
        let pipelines = || -> Result<PipelineManager, vk::Result> {
            Ok(PipelineManager::with_render_pass(
                device.clone(),
                descriptors,
                color_format,
                depth_format,
                extent,
                render_pass(SceneSplit::Capture)?,
            ))
        };
        Ok(Self {
            scene: pipelines()?,
            mask: pipelines()?.for_water_mask(),
            resume: render_pass(SceneSplit::Resume)?,
            final_layout,
        })
    }
}

pub(super) struct ReflectionCameras {
    pub world: PerFrameUniformBuffer,
    pub sky: Option<PerFrameUniformBuffer>,
    pub sun: Option<PerFrameUniformBuffer>,
    pub harbor: bool,
    pub half_size_planar: bool,
}

pub(super) struct ReflectionDrawLists<'a> {
    pub sky: &'a [std::rc::Rc<super::render_object::VulkanRenderObject>],
    pub opaque: &'a [std::rc::Rc<super::render_object::VulkanRenderObject>],
    pub cutout: &'a [std::rc::Rc<super::render_object::VulkanRenderObject>],
    pub sun: &'a [std::rc::Rc<super::render_object::VulkanRenderObject>],
    pub only: &'a [std::rc::Rc<super::render_object::VulkanRenderObject>],
    pub deferred_skin: &'a [std::rc::Rc<super::render_object::VulkanRenderObject>],
}

pub(super) struct WaterCameraFrames {
    uniform_buffers: Vec<Buffer>,
    descriptor_sets: Vec<vk::DescriptorSet>,
    descriptor_manager: Rc<DescriptorManager>,
}

impl WaterCameraFrames {
    pub(super) fn new(
        allocator: &Rc<DeviceAllocator>,
        descriptor_manager: Rc<DescriptorManager>,
        shadow_map: &ShadowMap,
        image_count: usize,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let uniform_buffers = (0..image_count)
            .map(|_| {
                Buffer::new_dynamic_buffer(
                    allocator,
                    BufferType::Uniform,
                    std::mem::size_of::<PerFrameUniformBuffer>(),
                    1,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let descriptor_sets =
            descriptor_manager.allocate_per_frame_descriptor_sets(&uniform_buffers)?;
        descriptor_manager.write_shadow_map_binding(
            &descriptor_sets,
            shadow_map.image_view(),
            shadow_map.sampler(),
        );
        Ok(Self {
            uniform_buffers,
            descriptor_sets,
            descriptor_manager,
        })
    }

    pub(super) fn write(
        &mut self,
        image_index: usize,
        ubo: &PerFrameUniformBuffer,
    ) -> vk::DescriptorSet {
        self.uniform_buffers[image_index].copy_memory_from(std::slice::from_ref(ubo));
        self.descriptor_sets[image_index]
    }
}

impl Drop for WaterCameraFrames {
    fn drop(&mut self) {
        self.descriptor_manager
            .free_per_frame_descriptor_sets(&self.descriptor_sets);
    }
}

pub(super) fn uses_harbor_refraction(object: &super::render_object::VulkanRenderObject) -> bool {
    is_harbor_water(object.material())
}

pub(super) fn writes_water_refraction_mask(
    object: &super::render_object::VulkanRenderObject,
) -> bool {
    uses_harbor_refraction(object) && object.material().params().emissive[3] < 3.5
}

pub(super) fn writes_planar_refraction_mask(
    object: &super::render_object::VulkanRenderObject,
) -> bool {
    let material = object.material();
    material.program_spec().surface_role() == crate::rendering::SurfaceRole::Water
        && material.params().emissive[3] < 0.0
}

pub(super) fn is_harbor_water(material: &super::material::VulkanMaterial) -> bool {
    material.program_spec().surface_role() == crate::rendering::SurfaceRole::Water
        && material.params().emissive[3] > 2.5
}

impl HarborReflectionPass {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        descriptors: &Rc<DescriptorManager>,
        shadow_map: &ShadowMap,
        color_format: vk::Format,
        depth_format: vk::Format,
        image_count: usize,
        extent: vk::Extent2D,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let reflection = WaterReflectionPass::new(
            instance,
            physical_device,
            device.clone(),
            allocator,
            descriptors.clone(),
            shadow_map,
            color_format,
            depth_format,
            image_count,
            extent,
        )?;
        let sky_camera_frames =
            WaterCameraFrames::new(allocator, descriptors.clone(), shadow_map, image_count)?;
        let sun_camera_frames =
            WaterCameraFrames::new(allocator, descriptors.clone(), shadow_map, image_count)?;
        let scene_pipelines = PipelineManager::with_render_pass(
            device.clone(),
            descriptors,
            color_format,
            depth_format,
            extent,
            RenderPass::new_offscreen(device.clone(), color_format, depth_format),
        );
        Ok(Self {
            reflection,
            sky_camera_frames,
            sun_camera_frames,
            scene_pipelines,
        })
    }
}

impl HarborRefractionPass {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        descriptors: &Rc<DescriptorManager>,
        shadow_map: &ShadowMap,
        color_format: vk::Format,
        depth_format: vk::Format,
        image_count: usize,
        extent: vk::Extent2D,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let half = half_scene_extent(extent);
        let refraction = WaterReflectionPass::with_usage(
            instance,
            physical_device,
            device.clone(),
            allocator,
            descriptors.clone(),
            shadow_map,
            color_format,
            depth_format,
            image_count,
            half,
            vk::ImageUsageFlags::TRANSFER_DST,
        )?;
        let scene_pipelines = PipelineManager::with_render_pass(
            device.clone(),
            descriptors,
            color_format,
            depth_format,
            half,
            RenderPass::new_offscreen(device.clone(), color_format, depth_format),
        );
        let mask_pipelines = PipelineManager::with_render_pass(
            device.clone(),
            descriptors,
            color_format,
            depth_format,
            half,
            RenderPass::new_offscreen(device, color_format, depth_format),
        )
        .for_water_mask();
        Ok(Self {
            refraction,
            scene_pipelines,
            mask_pipelines,
            snapshots: Vec::new(),
        })
    }
}

impl WaterReflectionPass {
    /// Copy a scene color region into this sampled target. The target must
    /// have transfer-destination usage; the source resumes as a color attachment.
    pub(super) fn downsample_scene_color(
        &self,
        command: vk::CommandBuffer,
        image: usize,
        source: vk::Image,
        viewport: crate::math::Rect,
    ) {
        let dest = self.color_images[image].vk_image();
        let subresource = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        let barrier = |image, old_layout, new_layout, from, to| {
            vk::ImageMemoryBarrier::default()
                .image(image)
                .subresource_range(subresource)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .old_layout(old_layout)
                .new_layout(new_layout)
                .src_access_mask(from)
                .dst_access_mask(to)
        };
        let device = &self.device;
        device.cmd_pipeline_barrier(
            command,
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                | vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::PipelineStageFlags::TRANSFER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[
                barrier(
                    source,
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                    vk::AccessFlags::TRANSFER_READ,
                ),
                barrier(
                    dest,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::AccessFlags::SHADER_READ,
                    vk::AccessFlags::TRANSFER_WRITE,
                ),
            ],
        );
        let layers = vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .layer_count(1);
        let offsets = |extent: vk::Extent2D| {
            [
                vk::Offset3D::default(),
                vk::Offset3D {
                    x: extent.width as i32,
                    y: extent.height as i32,
                    z: 1,
                },
            ]
        };
        device.cmd_blit_image(
            command,
            source,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            dest,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &[vk::ImageBlit::default()
                .src_subresource(layers)
                .src_offsets([
                    vk::Offset3D {
                        x: viewport.x as i32,
                        y: viewport.y as i32,
                        z: 0,
                    },
                    vk::Offset3D {
                        x: (viewport.x + viewport.width) as i32,
                        y: (viewport.y + viewport.height) as i32,
                        z: 1,
                    },
                ])
                .dst_subresource(layers)
                .dst_offsets(offsets(self.extent))],
            vk::Filter::LINEAR,
        );
        let depth_stages = vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS
            | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS;
        device.cmd_pipeline_barrier(
            command,
            vk::PipelineStageFlags::TRANSFER | depth_stages,
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT
                | vk::PipelineStageFlags::FRAGMENT_SHADER
                | depth_stages,
            vk::DependencyFlags::empty(),
            &[vk::MemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE)
                .dst_access_mask(
                    vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ
                        | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE,
                )],
            &[],
            &[
                barrier(
                    source,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                    vk::AccessFlags::TRANSFER_READ,
                    vk::AccessFlags::COLOR_ATTACHMENT_READ
                        | vk::AccessFlags::COLOR_ATTACHMENT_WRITE,
                ),
                barrier(
                    dest,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    vk::AccessFlags::TRANSFER_WRITE,
                    vk::AccessFlags::SHADER_READ,
                ),
            ],
        );
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        descriptor_manager: Rc<DescriptorManager>,
        shadow_map: &ShadowMap,
        color_format: vk::Format,
        depth_format: vk::Format,
        image_count: usize,
        extent: vk::Extent2D,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        Self::with_usage(
            instance,
            physical_device,
            device,
            allocator,
            descriptor_manager,
            shadow_map,
            color_format,
            depth_format,
            image_count,
            extent,
            vk::ImageUsageFlags::empty(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn with_usage(
        instance: &Instance,
        physical_device: vk::PhysicalDevice,
        device: Rc<Device>,
        allocator: &Rc<DeviceAllocator>,
        descriptor_manager: Rc<DescriptorManager>,
        shadow_map: &ShadowMap,
        color_format: vk::Format,
        depth_format: vk::Format,
        image_count: usize,
        extent: vk::Extent2D,
        extra_usage: vk::ImageUsageFlags,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let render_pass = RenderPass::new_offscreen(device.clone(), color_format, depth_format);

        let mut color_images = Vec::with_capacity(image_count);
        let mut color_views = Vec::with_capacity(image_count);
        let mut depth_images = Vec::with_capacity(image_count);
        let mut depth_views = Vec::with_capacity(image_count);
        let mut framebuffers = Vec::with_capacity(image_count);
        let camera_frames =
            WaterCameraFrames::new(allocator, descriptor_manager, shadow_map, image_count)?;

        for _ in 0..image_count {
            let color_img = Image::new_color_attachment_image_with(
                allocator,
                extent.width,
                extent.height,
                color_format,
                vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED | extra_usage,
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
                extent.width,
                extent.height,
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
                .width(extent.width)
                .height(extent.height)
                .layers(1);
            let fb = device.create_framebuffer(&fb_info)?;

            color_images.push(color_img);
            color_views.push(color_view);
            depth_images.push(depth_img);
            depth_views.push(depth_view);
            framebuffers.push(fb);
        }

        let sampler_info = vk::SamplerCreateInfo::default()
            .mag_filter(vk::Filter::LINEAR)
            .min_filter(vk::Filter::LINEAR)
            .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .mipmap_mode(vk::SamplerMipmapMode::LINEAR);
        let sampler = device.create_sampler(&sampler_info)?;

        Ok(Self {
            device,
            render_pass,
            color_images,
            color_views,
            _depth_images: depth_images,
            _depth_views: depth_views,
            framebuffers,
            sampler,
            camera_frames,
            extent,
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

    pub(super) fn update_ubo(
        &mut self,
        image_index: usize,
        ubo: &PerFrameUniformBuffer,
    ) -> vk::DescriptorSet {
        self.camera_frames.write(image_index, ubo)
    }
}

impl Drop for WaterReflectionPass {
    fn drop(&mut self) {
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

pub(super) fn water_sun_reflection_view(
    reflected_view: &Mat44,
    eye: Vec3,
    water_y: f32,
    fixed_position: Option<Vec3>,
) -> Option<Mat44> {
    let reflected_eye = Vec3::new(eye.x, 2.0 * water_y - eye.y, eye.z);
    if let Some(position) = fixed_position {
        let main = crate::scene::sun_billboard_frame(position, eye, 1.0)?;
        let reflected = crate::scene::sun_billboard_frame(position, reflected_eye, 1.0)?;
        // The submitted instance still has its main-view frame. Replace only
        // that frame's placement and facing for this reflected draw.
        let correction = Mat44::multiplied(&reflected, &Mat44::inversed(&main));
        return Some(Mat44::multiplied(reflected_view, &correction));
    }
    let mut follow_eye = Mat44::new_identity();
    follow_eye[1][3] = 2.0 * (water_y - eye.y);
    Some(Mat44::multiplied(reflected_view, &follow_eye))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_scene_extent_rounds_down_without_zero_image_dimensions() {
        assert_eq!(
            half_scene_extent(vk::Extent2D {
                width: 1258,
                height: 909
            }),
            vk::Extent2D {
                width: 629,
                height: 454
            }
        );
        assert_eq!(
            half_scene_extent(vk::Extent2D {
                width: 1,
                height: 1
            }),
            vk::Extent2D {
                width: 1,
                height: 1
            }
        );
    }

    #[test]
    fn reflected_harbor_frustum_includes_geometry_outside_the_main_view() {
        let mut camera = Camera::new_with_params(0.7, 16.0 / 9.0, 10.0, 5_000.0);
        camera.set_perspective_vertical_half_tan(0.25);
        camera
            .transform_mut()
            .set_position(&Vec3::new(0.0, 100.0, 0.0))
            .look_at(&Vec3::new(0.0, 0.0, -100.0));
        let reflected_view = mirrored_view_matrix(&camera, 0.0);
        let reflected = camera.frustum_for_view(&reflected_view);
        let main = camera.frustum();
        let min = [-5.0, 95.0, -205.0];
        let max = [5.0, 105.0, -195.0];
        assert!(!crate::math::aabb_visible(min, max, &main));
        assert!(crate::math::aabb_visible(min, max, &reflected));
        assert!(!crate::math::aabb_visible(
            [-5.0, 295.0, -205.0],
            [5.0, 305.0, -195.0],
            &reflected,
        ));
    }

    #[test]
    fn reflected_harbor_sun_keeps_its_offset_from_the_active_eye() {
        let mut camera = Camera::new_with_params(0.7, 16.0 / 9.0, 10.0, 5_000.0);
        let eye = Vec3::new(40.0, 110.0, -70.0);
        camera
            .transform_mut()
            .set_position(&eye)
            .look_at(&Vec3::new(200.0, 20.0, 60.0));
        let view = mirrored_view_matrix(&camera, 10.0);
        let sun_view = water_sun_reflection_view(&view, eye, 10.0, None).unwrap();
        let main_sun = Vec3::add(&eye, &Vec3::new(340.0, 220.0, 75.0));
        let reflected_sun = Vec3::new(main_sun.x, main_sun.y - 200.0, main_sun.z);
        let expected = Vec3::crossed_mat(&reflected_sun, &view);
        let actual = Vec3::crossed_mat(&main_sun, &sun_view);
        assert!(Vec3::sub(&actual, &expected).norm2() < 1e-6);
        assert!(Vec3::sub(&Vec3::crossed_mat(&main_sun, &view), &expected).norm2() > 1e4);
    }

    #[test]
    fn reflected_fixed_sun_keeps_its_center_and_refaces_the_mirrored_eye() {
        let eye = Vec3::new(40.0, 110.0, -70.0);
        let position = Vec3::new(80.0, 70.0, 150.0);
        let mirrored_eye = Vec3::new(40.0, -90.0, -70.0);
        let view = Mat44::new_identity();
        let correction = water_sun_reflection_view(&view, eye, 10.0, Some(position)).unwrap();
        let main = crate::scene::sun_billboard_frame(position, eye, 1.0).unwrap();
        let actual = Mat44::multiplied(&correction, &main);
        let expected = crate::scene::sun_billboard_frame(position, mirrored_eye, 1.0).unwrap();
        for row in 0..3 {
            for col in 0..4 {
                assert!((actual[row][col] - expected[row][col]).abs() < 1e-4);
            }
        }
    }

    #[test]
    fn scaled_reflection_frustum_clips_far_geometry_for_quality_three() {
        let mut camera = Camera::new_with_params(0.7, 16.0 / 9.0, 10.0, 4_000.0);
        camera
            .transform_mut()
            .set_position(&Vec3::new(0.0, 100.0, 0.0))
            .look_at(&Vec3::new(0.0, 100.0, -100.0));
        let view = mirrored_view_matrix(&camera, 0.0);
        let full = camera.frustum_for_view(&view);
        let q3_proj = camera.projection_with_far(camera.far_clip() * 0.75);
        let q3 = camera.frustum_for_view_and_projection(&view, &q3_proj);
        // Geometry at 3500 units is inside the 4000-unit full reflection but
        // clipped by quality 3's 0.75x (3000-unit) far plane.
        let far_box = ([-5.0, -105.0, -3505.0], [5.0, -95.0, -3495.0]);
        let near_box = ([-5.0, -105.0, -2505.0], [5.0, -95.0, -2495.0]);
        assert!(crate::math::aabb_visible(far_box.0, far_box.1, &full));
        assert!(!crate::math::aabb_visible(far_box.0, far_box.1, &q3));
        assert!(crate::math::aabb_visible(near_box.0, near_box.1, &q3));
    }
}
