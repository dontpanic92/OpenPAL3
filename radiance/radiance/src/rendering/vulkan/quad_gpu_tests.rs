use crate::rendering::{
    BlendMode, CullMode, DepthMode, MaterialDef, MipmapMode, Pal3QuadDraw, RenderObject,
    RenderObjectHandle, RenderingComponent, SamplerDef, ShaderProgram, TextureStore, VertexBuffer,
    VertexComponents,
    vulkan::{
        adhoc_command_runner::AdhocCommandRunner,
        buffer::{Buffer, BufferType},
        creation_helpers,
        descriptor_managers::DescriptorManager,
        device::Device,
        draw_frame::{DrawFrame, QuadPrepareFailure},
        image::Image,
        image_view::ImageView,
        instance::Instance,
        material::VulkanMaterial,
        pipeline_manager::PipelineManager,
        render_object::VulkanRenderObject,
        render_pass::RenderPass,
        shader_cache::VulkanShaderCache,
        texture::{VulkanTexture, VulkanTextureStore},
        uniform_buffers::{
            DynamicUniformBufferManager, PerFrameUniformBuffer, PerInstanceUniformBuffer,
        },
    },
};
use ash::vk;
use std::{rc::Rc, sync::Arc};

fn vertices(z: f32) -> VertexBuffer {
    effect_vertices(z, false)
}

fn effect_vertices(z: f32, lit: bool) -> VertexBuffer {
    let mut bytes = Vec::new();
    for (x, y, u) in [
        (-0.5f32, -0.5f32, 0.375f32),
        (0.5, -0.5, 4.375),
        (-0.5, 0.5, 0.375),
        (-0.5, 0.5, 0.375),
        (0.5, -0.5, 4.375),
        (0.5, 0.5, 4.375),
    ] {
        for value in [x, y, z] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&0x80a040c0u32.to_le_bytes());
        if lit {
            for value in [0.0f32, 0., 1.] {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        for value in [u, 0.25] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
    }
    VertexBuffer::new_with_data_blob(
        VertexComponents::POSITION
            | VertexComponents::DIFFUSE_ARGB
            | VertexComponents::TEXCOORD
            | if lit {
                VertexComponents::NORMAL
            } else {
                VertexComponents::empty()
            },
        bytes,
    )
}

fn draw(
    z: f32,
    material: MaterialDef,
    mut native: [[f32; 4]; 4],
    perspective: bool,
) -> Pal3QuadDraw {
    let mut vertices = vertices(z);
    if perspective {
        // Original square 90-degree projection, near=1/far=2, with fixed
        // D3D view Z reflection. Keep the same screen coverage and NDC depth.
        let distance = 2. / (2. - z);
        for index in 0..vertices.count() {
            vertices.set_vertex_blob(index, |bytes| {
                for offset in [0, 4] {
                    let value = f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
                    bytes[offset..offset + 4].copy_from_slice(&(value * distance).to_le_bytes());
                }
                bytes[8..12].copy_from_slice(&(-distance).to_le_bytes());
            });
        }
        native[2][2] = -2.;
        native[2][3] = -1.;
        native[3][0] *= distance;
        native[3][1] *= distance;
        native[3][2] = -2.;
        native[3][3] = 0.;
    }
    Pal3QuadDraw::new(vertices, material, native).unwrap()
}

fn expected_pixel(blends: impl IntoIterator<Item = bool>) -> [u8; 4] {
    // Wrapped, minified UVs land 1/4 of the way from texel zero to one.
    // This distinguishes linear base-level sampling from nearest/mip/anisotropy.
    let texture = [152.5, 132.5, 55., 159.75];
    let diffuse = [160., 64., 192., 128.];
    let source = std::array::from_fn::<_, 4, _>(|i| texture[i] * diffuse[i] / (255. * 255.));
    let mut destination = [20u8, 40, 60, 80];
    for additive in blends {
        for i in 0..4 {
            let factor = if additive { 1. } else { 1. - source[3] };
            destination[i] = (source[i] * source[3] * 255. + f64::from(destination[i]) * factor)
                .round()
                .clamp(0., 255.) as u8;
        }
    }
    destination
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn native_quad_gpu_preserves_argb_blending_depth_projection_and_linear_wrap_sampling() {
    check_quad_gpu(None, None);
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn pal3_screen_gpu_matches_native_bump_seed_and_uv_order() {
    use crate::rendering::vulkan::bloom::BloomPass;

    let entry = Rc::new(unsafe { ash::Entry::load().unwrap() });
    let instance = Rc::new(Instance::new(entry));
    let physical = creation_helpers::get_physical_device(instance.vk_instance()).unwrap();
    let family = unsafe {
        instance
            .vk_instance()
            .get_physical_device_queue_family_properties(physical)
    }
    .iter()
    .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS))
    .unwrap() as u32;
    let device = Rc::new(Device::new(instance.clone(), physical, family));
    let allocator = Rc::new(unsafe {
        vk_mem::Allocator::new(vk_mem::AllocatorCreateInfo::new(
            instance.vk_instance(),
            device.vk_device(),
            physical,
        ))
        .unwrap()
    });
    let pool = device
        .create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(family))
        .unwrap();
    let runner = Rc::new(AdhocCommandRunner::new(
        device.clone(),
        pool,
        device.get_device_queue(family, 0),
    ));
    let extent = vk::Extent2D {
        width: 256,
        height: 256,
    };
    let pixels: Vec<u8> = (0..256)
        .flat_map(|y| (0..256).flat_map(move |x| [x as u8, y as u8, 0, 255]))
        .collect();
    let source =
        VulkanTexture::from_buffer(&pixels, 256, 256, 256, &device, &allocator, &runner).unwrap();
    let source_view = ImageView::new_color_image_view(
        device.clone(),
        source.image().vk_image(),
        vk::Format::R8G8B8A8_UNORM,
        1,
    )
    .unwrap();
    let source_views = [source_view];
    let depth =
        Image::new_depth_image(instance.vk_instance(), physical, &allocator, 256, 256).unwrap();
    let depth_view =
        ImageView::new_depth_image_view(device.clone(), depth.vk_image(), depth.vk_format())
            .unwrap();
    let output = Image::new_color_attachment_image_with(
        &allocator,
        256,
        256,
        vk::Format::R8G8B8A8_UNORM,
        vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
    )
    .unwrap();
    let output_view =
        ImageView::new_color_image_view(device.clone(), output.vk_image(), output.vk_format(), 1)
            .unwrap();
    let render_pass =
        RenderPass::new_offscreen_blit_src(device.clone(), output.vk_format(), depth.vk_format());
    let attachments = [output_view.vk_image_view(), depth_view.vk_image_view()];
    let framebuffer = device
        .create_framebuffer(
            &vk::FramebufferCreateInfo::default()
                .render_pass(render_pass.vk_render_pass())
                .attachments(&attachments)
                .width(256)
                .height(256)
                .layers(1),
        )
        .unwrap();
    let descriptors = Rc::new(
        DescriptorManager::new(device.clone(), &instance, physical, &allocator, &runner).unwrap(),
    );
    let pass = BloomPass::new(
        device.clone(),
        &allocator,
        &descriptors,
        output.vk_format(),
        depth.vk_format(),
        extent,
        render_pass.vk_render_pass(),
        Some(&source_views),
        &[],
    )
    .unwrap();
    let mut readback = Buffer::new_staging_dst(&allocator, 256 * 256 * 4).unwrap();
    let mut first_distorted: Option<Vec<u8>> = None;
    let mut differing = 0;
    for seed in [Some(0u32), None, Some(0), Some(1), Some(0x12345678)] {
        runner
            .run_commands_one_shot(|dev, cb| unsafe {
                let clear = [
                    vk::ClearValue {
                        color: vk::ClearColorValue { float32: [0.; 4] },
                    },
                    vk::ClearValue {
                        depth_stencil: vk::ClearDepthStencilValue {
                            depth: 1.,
                            stencil: 0,
                        },
                    },
                ];
                dev.vk_device().cmd_begin_render_pass(
                    *cb,
                    &vk::RenderPassBeginInfo::default()
                        .render_pass(render_pass.vk_render_pass())
                        .framebuffer(framebuffer)
                        .render_area(vk::Rect2D {
                            offset: vk::Offset2D::default(),
                            extent,
                        })
                        .clear_values(&clear),
                    vk::SubpassContents::INLINE,
                );
                pass.record_scene_present(*cb, 0, seed);
                dev.vk_device().cmd_end_render_pass(*cb);
                dev.vk_device().cmd_pipeline_barrier(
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
                dev.vk_device().cmd_copy_image_to_buffer(
                    *cb,
                    output.vk_image(),
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    readback.vk_buffer(),
                    &[vk::BufferImageCopy::default()
                        .image_subresource(
                            vk::ImageSubresourceLayers::default()
                                .aspect_mask(vk::ImageAspectFlags::COLOR)
                                .layer_count(1),
                        )
                        .image_extent(vk::Extent3D {
                            width: 256,
                            height: 256,
                            depth: 1,
                        })],
                );
            })
            .unwrap();
        let actual = readback.read_into_vec(256 * 256 * 4);
        let Some(seed) = seed else {
            assert_eq!(
                actual, pixels,
                "disabling distortion must restore the scene"
            );
            continue;
        };
        let coords = || {
            [0, 1]
                .into_iter()
                .chain((32..224).step_by(13))
                .chain([254, 255])
        };
        for y in coords() {
            for x in coords() {
                let (dx, dy) = native_screen_displacement(seed, x, y);
                let index = (y * 256 + x) * 4;
                for (channel, expected) in [(0, x as f32 + dx), (1, y as f32 + dy)] {
                    let expected = expected.clamp(0., 255.);
                    let observed = actual[index + channel] as f32;
                    assert!(
                        (observed - expected).abs() <= 1.1,
                        "seed={seed:#x} ({x},{y}) channel={channel}: {observed} != {expected}"
                    );
                }
                assert_eq!(&actual[index + 2..index + 4], &[0, 255]);
            }
        }
        if let Some(first) = &first_distorted {
            if seed == 0 {
                assert_eq!(
                    actual, *first,
                    "re-enabling with the same seed changed the bump map"
                );
            }
            differing += (32..224)
                .step_by(13)
                .flat_map(|y| (32..224).step_by(13).map(move |x| (y * 256 + x) * 4))
                .filter(|&index| actual[index..index + 2] != first[index..index + 2])
                .count();
        } else {
            first_distorted = Some(actual);
        }
    }
    assert!(differing > 20);
    device.destroy_framebuffer(framebuffer);
    device.destroy_command_pool(pool);
}

fn native_screen_displacement(mut state: u32, x: usize, y: usize) -> (f32, f32) {
    fn rand(state: &mut u32) -> f32 {
        *state = state.wrapping_mul(214013).wrapping_add(2531011);
        ((*state >> 16) & 15) as f32
    }
    for _ in 0..(y * 256 + x) * 2 {
        rand(&mut state);
    }
    let first = rand(&mut state);
    let second = rand(&mut state);
    let angle = ((x as f32 / 256. - 1.) + (y as f32 / 256. - 1.)) * 12.566370964;
    let a = first + angle.cos() * 48.;
    let b = second + angle.sin() * 48.;
    // The retail writes at +0 and +1 become U and V in little-endian V8U8.
    let [u, v] = [((a + b) * 0.5) as i8, (a - b) as i8].map(f32::from);
    (u * 0.01 * 2., v * 0.01 * 2.)
}

fn check_quad_fog(
    device: &Rc<Device>,
    allocator: &Rc<vk_mem::Allocator>,
    runner: &Rc<AdhocCommandRunner>,
    descriptors: &Rc<DescriptorManager>,
    manager: &Arc<DynamicUniformBufferManager>,
    shaders: &VulkanShaderCache,
    textures: &mut VulkanTextureStore,
    target: &mut QuadReadback<'_>,
) {
    use crate::rendering::MaterialParams;
    let texture = TextureStore::get_or_update_straight("test::pal3-quad-fog", || {
        Some(image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([255, 0, 0, 255]),
        ))
    });
    for program in [ShaderProgram::Pal3Quad, ShaderProgram::Pal3Particle] {
        for exempt in [false, true] {
            let def = MaterialDef::builder(program)
                .textures(vec![texture.clone()])
                .blend(BlendMode::AlphaBlend)
                .depth(DepthMode::Disabled)
                .cull(CullMode::None)
                .params(MaterialParams {
                    alpha_ref: -1.,
                    fog_exempt: exempt,
                    ..MaterialParams::default()
                })
                .build();
            let material = Rc::new(VulkanMaterial::new(
                &def,
                device,
                allocator,
                runner,
                textures,
                shaders,
                descriptors,
            ));
            let mut native = *crate::math::Mat44::new_identity().floats();
            native[2][2] = -0.5;
            let mut vertices = vertices(0.);
            for index in 0..vertices.count() {
                vertices.set_vertex_blob(index, |bytes| {
                    bytes[8..12].copy_from_slice(&(-1.5f32).to_le_bytes());
                    bytes[12..16].copy_from_slice(&0xffffffffu32.to_le_bytes());
                });
            }
            let packet = Pal3QuadDraw::new(vertices, def, native).unwrap();
            let mut frame = DrawFrame::new(allocator, descriptors, manager);
            frame.prepare_with_quads(&[], &[(packet, material)]);
            target.fog = true;
            let pixels = target.render(&frame, 1.);
            let pixel = &pixels[(1 * 4 + 1) * 4..(1 * 4 + 2) * 4];
            let expected = if exempt {
                [255, 0, 0, 255]
            } else {
                [128, 128, 0, 255]
            };
            assert!(
                pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 1),
                "{program:?} exempt={exempt}: {pixel:?}"
            );
        }
    }
    target.fog = false;
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn actor_alpha_gpu_isolates_instances_and_queued_frames_and_restores_cutout() {
    check_quad_gpu(None, Some(ShaderProgram::Pal3Actor));
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn pal4_model_color_gpu_composes_clipping_and_preserves_cutouts_and_shared_frames() {
    check_quad_gpu(None, Some(ShaderProgram::TexturedNoLight));
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn pal5_prelit_lit_gpu_preserves_straight_filtering_blends_depth_and_inherited_fog() {
    check_quad_gpu(None, Some(ShaderProgram::Pal5PrelitLit));
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn pal5_prelit_gpu_combines_baked_color_lighting_and_straight_alpha() {
    check_quad_gpu(None, Some(ShaderProgram::Pal5PrelitLit));
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn dual_uv_gpu_preserves_mask_lighting_and_read_only_scene_depth() {
    check_quad_gpu(None, Some(ShaderProgram::TexturedDualUv));
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn pal3_geometry_gpu_matches_lighting_blend_modes_and_fog() {
    check_quad_gpu(None, Some(ShaderProgram::Pal3Lightmap));
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn pal5_gpu_matches_gloss_skin_and_light_aligned_normals() {
    check_quad_gpu(None, Some(ShaderProgram::Pal5PrelitGloss));
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn pal5_terrain_gpu_interpolates_vertex_lighting_and_blends_gloss_weights() {
    check_quad_gpu(None, Some(ShaderProgram::TerrainSplat));
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn pal5_static_gloss_gpu_interpolates_lighting_and_composes_shadowed_gloss() {
    check_quad_gpu(None, Some(ShaderProgram::StaticVertexGloss));
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn pal5_skin_gpu_interpolates_vertex_lambert_and_keeps_points_in_shadow() {
    check_quad_gpu(None, Some(ShaderProgram::Pal5SkinLit));
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn pal5_skin_normal_gpu_uses_geometric_vertex_normals_for_points() {
    check_quad_gpu(None, Some(ShaderProgram::Pal5SkinNormalLit));
}

#[test]
#[ignore = "requires a Vulkan device"]
fn pal5_tree_gpu_interpolates_vertex_lighting_without_sampling_shadows() {
    check_quad_gpu(None, Some(ShaderProgram::TexturedDynamicLit));
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn pal5_grass_gpu_tints_atlas_and_casts_shadows_from_wind_swept_cards() {
    check_quad_gpu(None, Some(ShaderProgram::GrassWind));
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn pal5_water_low_and_reflection_scope_gpu_matches_retail_gates() {
    check_quad_gpu(None, Some(ShaderProgram::Pal5Water));
}

#[test]
#[ignore = "requires PAL3_QUAD_AUTHORED_FRAMES and a working Vulkan loader/ICD"]
fn original_authored_quad_frames_match_reference_pixels_with_shipped_textures() {
    let frames = serde_json::from_slice(
        &std::fs::read(std::env::var("PAL3_QUAD_AUTHORED_FRAMES").unwrap()).unwrap(),
    )
    .unwrap();
    check_quad_gpu(Some(frames), None);
}

fn check_quad_gpu(authored: Option<AuthoredQuadFrames>, opacity: Option<ShaderProgram>) {
    let entry = Rc::new(unsafe { ash::Entry::load().unwrap() });
    let instance = Rc::new(Instance::new(entry));
    let physical = creation_helpers::get_physical_device(instance.vk_instance()).unwrap();
    let family = unsafe {
        instance
            .vk_instance()
            .get_physical_device_queue_family_properties(physical)
    }
    .iter()
    .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS))
    .unwrap() as u32;
    let device = Rc::new(Device::new(instance.clone(), physical, family));
    let allocator = Rc::new(unsafe {
        vk_mem::Allocator::new(vk_mem::AllocatorCreateInfo::new(
            instance.vk_instance(),
            device.vk_device(),
            physical,
        ))
        .unwrap()
    });
    let pool = device
        .create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(family))
        .unwrap();
    let runner = Rc::new(AdhocCommandRunner::new(
        device.clone(),
        pool,
        device.get_device_queue(family, 0),
    ));
    {
        let descriptors = Rc::new(
            DescriptorManager::new(device.clone(), &instance, physical, &allocator, &runner)
                .unwrap(),
        );
        let manager = Arc::new(DynamicUniformBufferManager::new(
            instance
                .get_physical_device_properties(physical)
                .limits
                .min_uniform_buffer_offset_alignment,
        ));
        let extent = authored
            .as_ref()
            .map(|frames| vk::Extent2D {
                width: frames.width,
                height: frames.height,
            })
            .unwrap_or(vk::Extent2D {
                width: 4,
                height: 4,
            });
        let color = Image::new_color_attachment_image_with(
            &allocator,
            extent.width,
            extent.height,
            vk::Format::R8G8B8A8_UNORM,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
        )
        .unwrap();
        let depth = Image::new_depth_image(
            instance.vk_instance(),
            physical,
            &allocator,
            extent.width,
            extent.height,
        )
        .unwrap();
        let color_view =
            ImageView::new_color_image_view(device.clone(), color.vk_image(), color.vk_format(), 1)
                .unwrap();
        let depth_view =
            ImageView::new_depth_image_view(device.clone(), depth.vk_image(), depth.vk_format())
                .unwrap();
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
                    .width(extent.width)
                    .height(extent.height)
                    .layers(1),
            )
            .unwrap();
        let shaders = VulkanShaderCache::new(device.clone());
        let mut textures = VulkanTextureStore::new();
        let mut pipelines = PipelineManager::new(
            device.clone(),
            &descriptors,
            color.vk_format(),
            depth.vk_format(),
            extent,
        );
        let mut readback =
            Buffer::new_staging_dst(&allocator, (extent.width * extent.height * 4) as usize)
                .unwrap();
        let identity = crate::math::Mat44::new_identity();
        let mut fog = PerFrameUniformBuffer::new(&identity, &identity);
        fog.set_fog(Some(([0., 1., 0.], 1., 2.)));
        let frame_ubos = [
            Buffer::new_dynamic_buffer_with_data(
                &allocator,
                BufferType::Uniform,
                &[PerFrameUniformBuffer::new(&identity, &identity)],
            )
            .unwrap(),
            Buffer::new_dynamic_buffer_with_data(&allocator, BufferType::Uniform, &[fog]).unwrap(),
        ];
        let frame_sets = descriptors
            .allocate_per_frame_descriptor_sets(&frame_ubos)
            .unwrap();
        let mut target = QuadReadback {
            runner: &runner,
            render_pass: &render_pass,
            framebuffer,
            extent,
            color: color.vk_image(),
            readback: &mut readback,
            pipelines: &mut pipelines,
            frame_sets: [frame_sets[0], frame_sets[1]],
            fog: false,
        };
        let mut bounded =
            Buffer::new_dynamic_buffer_with_data(&allocator, BufferType::Vertex, &[7u8; 16])
                .unwrap();
        assert!(bounded.try_copy_memory_from(&[9u8; 17]).is_err());
        assert_eq!(bounded.read_into_vec(16), [7u8; 16]);
        if opacity.is_none() && authored.is_none() {
            let shadow = super::super::shadow_map::ShadowMap::new(
                device.clone(),
                &instance,
                physical,
                &allocator,
            )
            .unwrap();
            check_scatter_retained_depth(
                &device,
                &allocator,
                &runner,
                &descriptors,
                &manager,
                &shaders,
                &mut textures,
                &mut target,
                &depth_view,
                depth.vk_format(),
                &shadow,
            );
            check_quad_fog(
                &device,
                &allocator,
                &runner,
                &descriptors,
                &manager,
                &shaders,
                &mut textures,
                &mut target,
            );
            let mut frame = DrawFrame::new(&allocator, &descriptors, &manager);
            let unchanged = target.render(&frame, 1.0);
            let result = Rc::new(std::cell::Cell::new(None));
            let probe = Pal3QuadDraw::visibility_probe(
                crate::math::Vec3::new(0.13, -0.21, 0.5),
                [extent.width as f32, extent.height as f32],
                result.clone(),
            )
            .unwrap();
            let material = Rc::new(VulkanMaterial::new(
                probe.material(),
                &device,
                &allocator,
                &runner,
                &mut textures,
                &shaders,
                &descriptors,
            ));
            let probes = [(probe, material)];
            for (scene_depth, visible) in [(0.8, true), (0.25, false), (0.8, true)] {
                frame.prepare_with_quads(&[], &probes);
                frame.prepare_visibility_query(&device);
                runner
                    .run_commands_one_shot(|_, cb| frame.reset_visibility_query(*cb))
                    .unwrap();
                assert_eq!(target.render(&frame, scene_depth), unchanged);
                frame.mark_visibility_submitted();
                frame.resolve_visibility_query();
                assert_eq!(result.take(), Some(visible));
            }
            check_particles(
                &device,
                &allocator,
                &runner,
                &descriptors,
                &manager,
                &shaders,
                &mut textures,
                &mut target,
            );
        }
        if opacity == Some(ShaderProgram::TexturedDualUv) {
            check_dual_uv(
                &device,
                &allocator,
                &runner,
                &descriptors,
                &manager,
                &shaders,
                &mut textures,
                &mut target,
            );
        } else if opacity == Some(ShaderProgram::Pal3Lightmap) {
            check_pal3_geometry(
                &device,
                &allocator,
                &runner,
                &descriptors,
                &manager,
                &shaders,
                &mut textures,
                &mut target,
            );
        } else if let Some(program @ ShaderProgram::Pal5PrelitLit) = opacity {
            check_prelit_lit(
                &device,
                &allocator,
                &runner,
                &descriptors,
                &manager,
                &shaders,
                &mut textures,
                &mut target,
                program,
            );
        } else if opacity == Some(ShaderProgram::GrassWind) {
            let shadow = super::super::shadow_map::ShadowMap::new(
                device.clone(),
                &instance,
                physical,
                &allocator,
            )
            .unwrap();
            for static_unshadowed in [false, true] {
                check_grass(
                    &device,
                    &allocator,
                    &runner,
                    &descriptors,
                    &manager,
                    &shaders,
                    &mut textures,
                    &mut target,
                    &shadow,
                    static_unshadowed,
                );
            }
        } else if opacity == Some(ShaderProgram::Pal5PrelitGloss) {
            let shadow_map = super::super::shadow_map::ShadowMap::new(
                device.clone(),
                &instance,
                physical,
                &allocator,
            )
            .unwrap();
            check_title_lighting(
                &device,
                &allocator,
                &runner,
                &descriptors,
                &manager,
                &shaders,
                &mut textures,
                &mut target,
                &shadow_map,
            );
        } else if let Some(
            program @ (ShaderProgram::TerrainSplat
            | ShaderProgram::StaticVertexGloss
            | ShaderProgram::Pal5SkinLit
            | ShaderProgram::Pal5SkinNormalLit
            | ShaderProgram::TexturedDynamicLit),
        ) = opacity
        {
            let shadow_map = super::super::shadow_map::ShadowMap::new(
                device.clone(),
                &instance,
                physical,
                &allocator,
            )
            .unwrap();
            check_vertex_lighting(
                &device,
                &allocator,
                &runner,
                &descriptors,
                &manager,
                &shaders,
                &mut textures,
                &mut target,
                &shadow_map,
                program,
            );
        } else if opacity == Some(ShaderProgram::Pal5Water) {
            check_pal5_water_low(
                &device,
                &allocator,
                &runner,
                &descriptors,
                &manager,
                &shaders,
                &mut textures,
                &mut target,
            );
        } else if let Some(program) = opacity {
            if program == ShaderProgram::Pal3Actor {
                check_actor_sampling(
                    &device,
                    &allocator,
                    &runner,
                    &descriptors,
                    &manager,
                    &shaders,
                    &mut textures,
                    &mut target,
                );
            }
            let programs = if program == ShaderProgram::Pal3Actor {
                vec![program]
            } else {
                vec![
                    ShaderProgram::TexturedNoLight,
                    ShaderProgram::TexturedLightmap,
                ]
            };
            for program in programs {
                for (dynamic, blend) in [
                    (true, BlendMode::AlphaTest),
                    (false, BlendMode::Opaque),
                    (false, BlendMode::AlphaBlend),
                ] {
                    if program == ShaderProgram::Pal3Actor && blend == BlendMode::AlphaBlend {
                        continue;
                    }
                    check_actor_alpha(
                        &device,
                        &allocator,
                        &runner,
                        &descriptors,
                        &manager,
                        &shaders,
                        &mut textures,
                        &mut target,
                        dynamic,
                        blend,
                        program,
                    );
                }
            }
        } else if authored.is_none() {
            for perspective in [false, true] {
                for slot in 0..4 {
                    for clear_depth in [0.4f32, 0.5, 0.8] {
                        let texture = TextureStore::get_or_update_straight(
                            &format!(
                                "test::pal3-ordered-quad-{perspective}-{slot}-{}",
                                clear_depth.to_bits()
                            ),
                            || {
                                Some(
                                    image::RgbaImage::from_raw(
                                        2,
                                        2,
                                        vec![
                                            200, 100, 50, 128, 10, 230, 70, 255, 250, 50, 90, 255,
                                            50, 250, 10, 255,
                                        ],
                                    )
                                    .unwrap(),
                                )
                            },
                        );
                        let additive = slot % 2 == 0;
                        let def = MaterialDef::builder(ShaderProgram::Pal3Quad)
                            .textures_with_samplers(
                                vec![texture.clone()],
                                vec![SamplerDef {
                                    mipmap_mode: MipmapMode::Disabled,
                                    anisotropy: false,
                                    ..SamplerDef::DEFAULT
                                }],
                            )
                            .blend(if additive {
                                BlendMode::Additive
                            } else {
                                BlendMode::AlphaBlend
                            })
                            .depth(if slot < 2 {
                                DepthMode::Disabled
                            } else {
                                DepthMode::TestOnly
                            })
                            .cull(CullMode::None)
                            .build();
                        let material = Rc::new(VulkanMaterial::new(
                            &def,
                            &device,
                            &allocator,
                            &runner,
                            &mut textures,
                            &shaders,
                            &descriptors,
                        ));
                        let other_def = def
                            .clone()
                            .with_blend(if additive {
                                BlendMode::AlphaBlend
                            } else {
                                BlendMode::Additive
                            })
                            .with_depth(def.depth());
                        let alternate = Rc::new(VulkanMaterial::new(
                            &other_def,
                            &device,
                            &allocator,
                            &runner,
                            &mut textures,
                            &shaders,
                            &descriptors,
                        ));
                        let mut native = [[0f32; 4]; 4];
                        for i in 0..4 {
                            native[i][i] = 1.;
                        }
                        native[3][0] = 0.5;
                        native[3][1] = 0.5;
                        let mut frame = DrawFrame::new(&allocator, &descriptors, &manager);
                        let empty = VertexBuffer::new(vertices(0.4).components(), 0);
                        let draws = vec![
                            (
                                draw(0.4, def.clone(), native, perspective),
                                material.clone(),
                            ),
                            (
                                Pal3QuadDraw::new(empty, def.clone(), native).unwrap(),
                                material.clone(),
                            ),
                            (
                                draw(0.6, other_def.clone(), native, perspective),
                                alternate.clone(),
                            ),
                            (
                                draw(0.4, def.clone(), native, perspective),
                                material.clone(),
                            ),
                        ];
                        frame.prepare_with_quads(&[], &draws);
                        let mut next = DrawFrame::new(&allocator, &descriptors, &manager);
                        native[3][0] = -0.5;
                        native[3][1] = -0.5;
                        next.prepare_with_quads(
                            &[],
                            &[(
                                draw(0.1, other_def.clone(), native, perspective),
                                alternate.clone(),
                            )],
                        );
                        let weak = Rc::downgrade(&material);
                        let weak_alternate = Rc::downgrade(&alternate);
                        let weak_texture = Rc::downgrade(&material.textures()[0]);
                        drop(draws);
                        drop(material);
                        drop(alternate);
                        textures = VulkanTextureStore::new();
                        assert!(weak.upgrade().is_some() && weak_texture.upgrade().is_some());
                        let mut render_current =
                            |current: &DrawFrame| target.render(current, clear_depth);
                        if !perspective && slot == 0 && clear_depth == 0.4 {
                            let mut failure_native = [[0f32; 4]; 4];
                            for i in 0..4 {
                                failure_native[i][i] = 1.;
                            }
                            failure_native[3][0] = 0.5;
                            failure_native[3][1] = 0.5;
                            let failures = [
                                QuadPrepareFailure::Descriptor(0),
                                QuadPrepareFailure::Descriptor(1),
                                QuadPrepareFailure::VertexUpload,
                                QuadPrepareFailure::ModelBuffer,
                            ];
                            for failure in failures {
                                let mut failed = DrawFrame::new(&allocator, &descriptors, &manager);
                                let material = weak.upgrade().unwrap();
                                let alternate = weak_alternate.upgrade().unwrap();
                                let mut draws: Vec<_> = (0..63)
                                    .map(|_| {
                                        (
                                            Pal3QuadDraw::new(
                                                VertexBuffer::new(vertices(0.4).components(), 0),
                                                def.clone(),
                                                failure_native,
                                            )
                                            .unwrap(),
                                            material.clone(),
                                        )
                                    })
                                    .collect();
                                draws.extend([
                                    (
                                        draw(0.4, def.clone(), failure_native, false),
                                        material.clone(),
                                    ),
                                    (
                                        draw(0.4, other_def.clone(), failure_native, false),
                                        alternate.clone(),
                                    ),
                                ]);
                                assert_eq!(failed.prepare_with_quads(&[], &draws[63..]), 2);
                                failed.quad_failure = Some(failure);
                                assert_eq!(failed.prepare_with_quads(&[], &draws), 0);
                                assert!(failed.quad_failure.is_none());
                                let pixels = render_current(&failed);
                                assert!(pixels.chunks_exact(4).all(|p| p == [20, 40, 60, 80]));
                                assert_eq!(failed.prepare_with_quads(&[], &draws), 65);
                                let pixels = render_current(&failed);
                                for y in 0..4 {
                                    for x in 0..4 {
                                        let expected = if x >= 2 && y < 2 {
                                            expected_pixel([additive, !additive])
                                        } else {
                                            [20, 40, 60, 80]
                                        };
                                        assert!(
                                            pixels[(y * 4 + x) * 4..(y * 4 + x + 1) * 4]
                                                .iter()
                                                .zip(expected)
                                                .all(|(&a, b)| a.abs_diff(b) <= 1)
                                        );
                                    }
                                }
                            }
                        }
                        for frame_index in 0..3 {
                            let current = if frame_index == 1 { &next } else { &frame };
                            let pixels = render_current(current);
                            let foreground = if frame_index == 0 {
                                expected_pixel(
                                    [(0.4, additive), (0.6, !additive), (0.4, additive)]
                                        .into_iter()
                                        .filter(|(z, _)| slot < 2 || *z < clear_depth)
                                        .map(|(_, blend)| blend),
                                )
                            } else {
                                expected_pixel([!additive])
                            };
                            for y in 0..4 {
                                for x in 0..4 {
                                    let inside = match frame_index {
                                        0 => x >= 2 && y < 2,
                                        1 => x < 2 && y >= 2,
                                        _ => x >= 2 && y >= 2,
                                    };
                                    let expected =
                                        if inside { foreground } else { [20, 40, 60, 80] };
                                    let actual = &pixels[(y * 4 + x) * 4..(y * 4 + x + 1) * 4];
                                    assert!(
                                        actual
                                            .iter()
                                            .zip(expected)
                                            .all(|(&a, b)| a.abs_diff(b) <= 1),
                                        "perspective={perspective} frame={frame_index} slot={slot} depth={clear_depth} pixel=({x},{y}) actual={actual:?} expected={expected:?}"
                                    );
                                }
                                if frame_index == 0 {
                                    frame.prepare(&[]);
                                    assert!(weak.upgrade().is_none());
                                    native[3][0] = 0.5;
                                    frame.prepare_with_quads(
                                        &[],
                                        &[(
                                            draw(0.1, other_def.clone(), native, perspective),
                                            weak_alternate.upgrade().unwrap(),
                                        )],
                                    );
                                    assert!(weak_texture.upgrade().is_some());
                                } else if frame_index == 1 {
                                    next.prepare(&[]);
                                    assert!(weak_alternate.upgrade().is_some());
                                } else {
                                    frame.prepare(&[]);
                                    assert!(weak_alternate.upgrade().is_none());
                                    assert!(weak_texture.upgrade().is_none());
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(authored) = authored {
            let gpu_textures: Vec<_> = authored
                .textures
                .iter()
                .map(|texture| {
                    TextureStore::get_or_update_straight(&texture.name, || {
                        Some(
                            image::RgbaImage::from_raw(
                                texture.width,
                                texture.height,
                                texture.rgba.clone(),
                            )
                            .unwrap(),
                        )
                    })
                })
                .collect();
            let mut materials = std::collections::BTreeMap::new();
            let mut frame = DrawFrame::new(&allocator, &descriptors, &manager);
            let mut visible_cases = std::collections::BTreeSet::new();
            let mut cases = std::collections::BTreeSet::new();
            let mut checked = 0;
            for input in &authored.frames {
                cases.insert(input.case);
                let draws: Vec<_> = input
                    .draws
                    .iter()
                    .map(|draw| {
                        assert!(draw.material_slot < 4);
                        let def = MaterialDef::builder(ShaderProgram::Pal3Quad)
                            .textures_with_samplers(
                                vec![gpu_textures[draw.texture].clone()],
                                vec![SamplerDef {
                                    mipmap_mode: MipmapMode::Disabled,
                                    anisotropy: false,
                                    ..SamplerDef::DEFAULT
                                }],
                            )
                            .blend(if draw.material_slot % 2 == 0 {
                                BlendMode::Additive
                            } else {
                                BlendMode::AlphaBlend
                            })
                            .depth(if draw.material_slot < 2 {
                                DepthMode::Disabled
                            } else {
                                DepthMode::TestOnly
                            })
                            .cull(CullMode::None)
                            .build();
                        let material = materials
                            .entry((draw.texture, draw.material_slot))
                            .or_insert_with(|| {
                                Rc::new(VulkanMaterial::new(
                                    &def,
                                    &device,
                                    &allocator,
                                    &runner,
                                    &mut textures,
                                    &shaders,
                                    &descriptors,
                                ))
                            });
                        (
                            Pal3QuadDraw::new(
                                VertexBuffer::new_with_data_blob(
                                    vertices(0.).components(),
                                    draw.vertices.clone(),
                                ),
                                def,
                                draw.matrix,
                            )
                            .unwrap(),
                            material.clone(),
                        )
                    })
                    .collect();
                assert_eq!(frame.prepare_with_quads(&[], &draws), draws.len() as u64);
                let pixels = target.render(&frame, 1.);
                if draws.is_empty() {
                    assert!(pixels.chunks_exact(4).all(|p| p == [20, 40, 60, 80]));
                }
                if pixels.chunks_exact(4).any(|p| p[..3] != [20, 40, 60]) {
                    visible_cases.insert(input.case);
                }
                let triangles = reference_triangles(input, target.extent);
                for y in (3..authored.height).step_by(7) {
                    for x in (3..authored.width).step_by(7) {
                        let Some(expected) = reference_pixel(
                            &triangles,
                            &authored.textures,
                            [f64::from(x) + 0.5, f64::from(y) + 0.5],
                        ) else {
                            continue;
                        };
                        let offset = ((y * authored.width + x) * 4) as usize;
                        let actual = &pixels[offset..offset + 4];
                        // Filtered UNORM rounding accumulates across overlapping draws.
                        assert!(
                            actual
                                .iter()
                                .zip(expected)
                                .all(|(&a, b)| a.abs_diff(b) <= 3),
                            "case={} frame={} pixel=({x},{y}) actual={actual:?} reference={expected:?}",
                            input.case,
                            input.frame
                        );
                        checked += 1;
                    }
                }
            }
            assert!(!cases.is_empty());
            assert_eq!(
                visible_cases, cases,
                "every authored graph must actually render RGB"
            );
            eprintln!(
                "PASS: {} authored Vulkan readbacks; {checked} independent interior pixel comparisons; {} RGB-visible graphs; {} shipped textures",
                authored.frames.len(),
                cases.len(),
                authored.textures.len()
            );
        }
        device.destroy_framebuffer(framebuffer);
    }
    device.destroy_command_pool(pool);
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn color_visibility_gpu_detects_translucent_occlusion_but_ignores_overlays() {
    let entry = Rc::new(unsafe { ash::Entry::load().unwrap() });
    let instance = Rc::new(Instance::new(entry));
    let physical = creation_helpers::get_physical_device(instance.vk_instance()).unwrap();
    let family = unsafe {
        instance
            .vk_instance()
            .get_physical_device_queue_family_properties(physical)
    }
    .iter()
    .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS))
    .unwrap() as u32;
    let device = Rc::new(Device::new(instance.clone(), physical, family));
    let allocator = Rc::new(unsafe {
        vk_mem::Allocator::new(vk_mem::AllocatorCreateInfo::new(
            instance.vk_instance(),
            device.vk_device(),
            physical,
        ))
        .unwrap()
    });
    let pool = device
        .create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(family))
        .unwrap();
    {
        let runner = Rc::new(AdhocCommandRunner::new(
            device.clone(),
            pool,
            device.get_device_queue(family, 0),
        ));
        let descriptors = Rc::new(
            DescriptorManager::new(device.clone(), &instance, physical, &allocator, &runner)
                .unwrap(),
        );
        let alignment = instance
            .get_physical_device_properties(physical)
            .limits
            .min_uniform_buffer_offset_alignment;
        check_color_visibility(
            &instance,
            physical,
            &device,
            &allocator,
            &runner,
            &descriptors,
            &Arc::new(DynamicUniformBufferManager::new(alignment)),
            &VulkanShaderCache::new(device.clone()),
            &mut VulkanTextureStore::new(),
        );
    }
    device.destroy_command_pool(pool);
}

fn check_color_visibility(
    instance: &super::super::instance::Instance,
    physical_device: vk::PhysicalDevice,
    device: &Rc<Device>,
    allocator: &Rc<vk_mem::Allocator>,
    runner: &Rc<AdhocCommandRunner>,
    descriptors: &Rc<DescriptorManager>,
    manager: &Arc<DynamicUniformBufferManager>,
    shaders: &VulkanShaderCache,
    textures: &mut VulkanTextureStore,
) {
    use super::super::color_visibility::{ColorVisibilityRequest, ColorVisibilityTarget};
    use crate::{
        math::{Mat44, Rect},
        rendering::{MaterialParams, SimpleMaterialDef},
    };

    let mut target = ColorVisibilityTarget::new(
        instance,
        physical_device,
        device.clone(),
        allocator,
        descriptors,
        vk::Format::R8G8B8A8_UNORM,
    )
    .unwrap();
    let mut quad = |name, color, right, background, overlay| {
        let def = SimpleMaterialDef::create_with_image(
            name,
            Some(image::RgbaImage::from_pixel(1, 1, image::Rgba(color))),
        )
        .with_blend(BlendMode::AlphaBlend)
        .with_cull(CullMode::None)
        .with_params(MaterialParams {
            visibility_background: background,
            render_last: overlay,
            ..Default::default()
        });
        let material = Rc::new(VulkanMaterial::new(
            &def,
            device,
            allocator,
            runner,
            textures,
            shaders,
            descriptors,
        ));
        let vertices = [
            (-1., -1.),
            (right, -1.),
            (-1., 1.),
            (-1., 1.),
            (right, -1.),
            (right, 1.),
        ]
        .into_iter()
        .flat_map(|(x, y)| {
            [x, y, 0.1f32, 0.5, 0.5]
                .into_iter()
                .flat_map(f32::to_le_bytes)
        })
        .collect();
        Rc::new(
            VulkanRenderObject::new(
                VertexBuffer::new_with_data_blob(
                    VertexComponents::POSITION | VertexComponents::TEXCOORD,
                    vertices,
                ),
                (0..6).collect(),
                material,
                false,
                allocator,
                runner,
                manager,
                descriptors,
            )
            .unwrap(),
        )
    };
    let sky = quad("test::color_probe_sky", [255, 0, 0, 255], 1., true, false);
    let translucent = quad(
        "test::color_probe_glass",
        [0, 0, 255, 128],
        0.,
        false,
        false,
    );
    let overlay = quad(
        "test::color_probe_overlay",
        [0, 255, 0, 255],
        1.,
        false,
        true,
    );
    let identity = Mat44::new_identity();
    let uniform = Buffer::new_dynamic_buffer_with_data(
        allocator,
        BufferType::Uniform,
        &[PerFrameUniformBuffer::new(&identity, &identity)],
    )
    .unwrap();
    let sets = descriptors
        .allocate_per_frame_descriptor_sets(std::slice::from_ref(&uniform))
        .unwrap();
    let mut frame = DrawFrame::new(allocator, descriptors, manager);
    let buckets = [sky, translucent, overlay];
    let instances: Vec<_> = buckets
        .iter()
        .map(|obj| (obj.clone(), PerInstanceUniformBuffer::_new(&identity)))
        .collect();
    frame.prepare_visible_with_quads(&instances, &[], &[], &[]);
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
    let viewport = Rect {
        x: 13.,
        y: 7.,
        width: 16.,
        height: 12.,
    };
    let result = Rc::new(std::cell::Cell::new(None));
    for (x, expected) in [(0.5, true), (-0.5, false), (0.5, true)] {
        let probe = ColorVisibilityRequest {
            center: [x, 0.],
            buffer: frame.color_visibility_buffer().unwrap(),
            result: result.clone(),
        };
        runner
            .run_commands_one_shot(|_, cb| {
                target.record(
                    *cb,
                    viewport,
                    &probe,
                    sets[0],
                    [&[], &[], &buckets],
                    &frame,
                    &clear,
                )
            })
            .unwrap();
        assert_eq!(result.get(), None);
        frame.mark_color_visibility_submitted(probe.result);
        frame.resolve_color_visibility();
        assert_eq!(result.take(), Some(expected));
    }
    descriptors.free_per_frame_descriptor_sets(&sets);
}

fn check_prelit_lit(
    device: &Rc<Device>,
    allocator: &Rc<vk_mem::Allocator>,
    runner: &Rc<AdhocCommandRunner>,
    descriptors: &Rc<DescriptorManager>,
    manager: &Arc<DynamicUniformBufferManager>,
    shaders: &VulkanShaderCache,
    textures: &mut VulkanTextureStore,
    target: &mut QuadReadback<'_>,
    program: ShaderProgram,
) {
    use crate::{comdef::IEntityExt, math::Mat44, scene::CoreEntity};
    use BlendMode::{Additive, AlphaBlend};
    use CullMode::{Back, None as TwoSided};
    use DepthMode::{TestOnly, TestWriteLessEqual};

    let texture =
        TextureStore::get_or_update_straight(&format!("test::{program:?}-straight"), || {
            Some(image::RgbaImage::from_raw(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 0]).unwrap())
        });
    let lit = program == ShaderProgram::Pal5PrelitLit;
    for fog_enabled in [false, true] {
        let mut per_frame =
            PerFrameUniformBuffer::new(&Mat44::new_identity(), &Mat44::new_identity());
        per_frame.set_fog(fog_enabled.then_some(([0.1, 0.4, 0.8], 0., 1.)));
        if lit {
            let (ambient, sun) = ([0.1, 0., 0.2], [0.2, 0., 0.4]);
            if fog_enabled {
                per_frame.set_lighting([0.3, 0., 0.05], &[]);
                per_frame.set_sun(Some(([0., 0., 1.], [0.04, 0., 0.6])));
                per_frame.set_pal5_prelit_colors(Some((ambient, sun)));
            } else {
                per_frame.set_lighting(ambient, &[]);
                per_frame.set_sun(Some(([0., 0., 1.], sun)));
            }
        }
        let ubos =
            [
                Buffer::new_dynamic_buffer_with_data(allocator, BufferType::Uniform, &[per_frame])
                    .unwrap(),
            ];
        let frame_sets = descriptors
            .allocate_per_frame_descriptor_sets(&ubos)
            .unwrap();
        for fog_exempt in [false, true] {
            for (blend, uv_scale, uv_offset, vertex_alpha, cull, depth_mode) in [
                (AlphaBlend, 1., 0., 0, TwoSided, TestOnly),
                (Additive, 1., 0., 254, TwoSided, TestOnly),
                (AlphaBlend, 0.5, 0.5, 25, TwoSided, TestOnly),
                (AlphaBlend, 1., 0., 254, Back, TestOnly),
                (AlphaBlend, 0.5, 0.5, 199, TwoSided, TestWriteLessEqual),
                (AlphaBlend, 0.5, 0.5, 200, TwoSided, TestWriteLessEqual),
            ] {
                let alpha_ref = if depth_mode == TestWriteLessEqual {
                    199.5 / 255.
                } else {
                    -1.
                };
                let keyed = alpha_ref < 0. && cull == TwoSided;
                let modulated = lit && alpha_ref >= 0.;
                let authored_alpha = if lit && keyed {
                    201
                } else if modulated {
                    vertex_alpha
                } else {
                    255
                };
                let material = Rc::new(VulkanMaterial::new(
                    &MaterialDef::builder(program)
                        .textures(vec![texture.clone()])
                        .blend(blend)
                        .params(crate::rendering::MaterialParams {
                            fog_exempt,
                            alpha_ref,
                            tint: [128. / 255., 1., 64. / 255., authored_alpha as f32 / 255.],
                            ambient: [0.5, 0.5, if modulated { 1. } else { 0. }, 0.],
                            uv_scale: [uv_scale, 1.],
                            uv_offset: [uv_offset, 0.],
                            ..Default::default()
                        })
                        .depth(depth_mode)
                        .cull(cull)
                        .build(),
                    device,
                    allocator,
                    runner,
                    textures,
                    shaders,
                    descriptors,
                ));
                let objects: Vec<_> = [-0.5, -0.3]
                    .into_iter()
                    .enumerate()
                    .map(|(layer, z)| {
                        let mut vertices = effect_vertices(z, lit);
                        for index in 0..vertices.count() {
                            vertices.set_component(
                                index,
                                VertexComponents::POSITION,
                                |point: &mut crate::math::Vec3| {
                                    // Reflect the nearer layer to show the opposite side.
                                    point.x *= if cull == CullMode::Back && layer == 0 {
                                        -2.
                                    } else {
                                        2.
                                    };
                                    point.y *= 2.;
                                },
                            );
                            vertices.set_component(
                                index,
                                VertexComponents::TEXCOORD,
                                |uv: &mut crate::math::Vec2| *uv = crate::math::Vec2::new(1.5, 0.5),
                            );
                            vertices.set_component(
                                index,
                                VertexComponents::DIFFUSE_ARGB,
                                |argb: &mut u32| {
                                    *argb = (vertex_alpha << 24)
                                        | if lit { 0x0040ee80 } else { 0x00fbee80 };
                                },
                            );
                        }
                        Rc::new(
                            VulkanRenderObject::new(
                                vertices,
                                (0..6).collect(),
                                material.clone(),
                                false,
                                allocator,
                                runner,
                                manager,
                                descriptors,
                            )
                            .unwrap(),
                        )
                    })
                    .collect();
                let entity = CoreEntity::create("PAL4 effect GPU".into(), true);
                let mut component = RenderingComponent::new();
                for object in &objects {
                    if lit && keyed {
                        assert!(object.set_color_override(Some([128, 255, 64, 2])));
                        assert!(object.pal5_prelit_opacity_culled());
                        assert!(object.set_color_override(Some([128, 255, 64, 3])));
                        assert!(!object.pal5_prelit_opacity_culled());
                    }
                    if keyed {
                        assert!(object.set_color_override(Some([128, 255, 64, 128])));
                    }
                    component.push_render_object(RenderObjectHandle::from_vulkan(object.clone()));
                }
                entity.set_rendering_component(Some(Rc::new(component)));
                let mut frame = DrawFrame::new(allocator, descriptors, manager);
                frame.prepare(&[entity]);
                for clear_depth in [0.1, 0.3, 1.] {
                    let pixels = target.render_with(clear_depth, |device, cb, pipelines| {
                        let pipeline = pipelines.create_pipeline_if_not_exist(&material);
                        device.cmd_bind_pipeline(
                            cb,
                            vk::PipelineBindPoint::GRAPHICS,
                            pipeline.vk_pipeline(),
                        );
                        for object in &objects {
                            device.cmd_bind_vertex_buffers(
                                cb,
                                0,
                                &[frame.vertex_buffer(object)],
                                &[0],
                            );
                            device.cmd_bind_descriptor_sets(
                                cb,
                                vk::PipelineBindPoint::GRAPHICS,
                                pipeline.pipeline_layout().vk_pipeline_layout(),
                                0,
                                &[
                                    frame_sets[0],
                                    frame.descriptor_set(),
                                    object.vk_descriptor_set(),
                                    frame.material_descriptor_set(object.material()),
                                ],
                                &[frame.get_offset(object.dub_index()) as u32],
                            );
                            unsafe {
                                device.vk_device().cmd_draw(cb, 6, 1, 0, 0);
                            }
                        }
                    });
                    let mut expected = [20u8, 40, 60, 80];
                    let mut tolerance = 0;
                    for (depth, distance) in [(0.25, 0.5), (0.35, 0.3)] {
                        if depth > clear_depth || (cull == CullMode::Back && distance == 0.5) {
                            continue;
                        }
                        let (red, blue, alpha) = if lit {
                            let red = 64. / 255. + 0.15;
                            let blue = 128. / 255. + 0.3;
                            if keyed || modulated {
                                (
                                    red * 128. / 255.,
                                    blue * 64. / 255.,
                                    if keyed { 100 } else { authored_alpha } as f32 / 255.,
                                )
                            } else {
                                (red, blue, 1.)
                            }
                        } else if keyed {
                            (
                                251. / 255. * 128. / 255.,
                                128. / 255. * 64. / 255.,
                                vertex_alpha as f32 / 255. * 128. / 255.,
                            )
                        } else {
                            (251. / 255., 128. / 255., vertex_alpha as f32 / 255.)
                        };
                        let mut source = if uv_scale == 1. {
                            [0.5 * red, 0., 0.5 * blue, 0.5 * alpha]
                        } else {
                            [red, 0., 0., alpha]
                        };
                        if source[3] < alpha_ref {
                            continue;
                        }
                        // Filter/blend UNORM rounding can cost one LSB per draw.
                        tolerance += 1;
                        if fog_enabled && !fog_exempt {
                            for (rgb, fog) in source[..3].iter_mut().zip([0.1, 0.4, 0.8]) {
                                *rgb = *rgb * (1. - distance) + fog * distance;
                            }
                        }
                        let destination = if blend == BlendMode::Additive {
                            1.
                        } else {
                            1. - source[3]
                        };
                        expected = std::array::from_fn(|i| {
                            (source[i] * source[3] * 255. + f32::from(expected[i]) * destination)
                                .round()
                                .clamp(0., 255.) as u8
                        });
                        if depth_mode == DepthMode::TestWriteLessEqual {
                            break;
                        }
                    }
                    for pixel in pixels.chunks_exact(4) {
                        assert!(
                            pixel
                                .iter()
                                .zip(expected)
                                .all(|(&a, b)| a.abs_diff(b) <= tolerance),
                            "fog={fog_enabled}/{fog_exempt}, blend={blend:?}, cull={cull:?}, UV={uv_scale}/{uv_offset}, depth={clear_depth}: {pixel:?} != {expected:?}"
                        );
                    }
                }
            }
        }
        descriptors.free_per_frame_descriptor_sets(&frame_sets);
    }
}

struct QuadReadback<'a> {
    runner: &'a AdhocCommandRunner,
    render_pass: &'a RenderPass,
    framebuffer: vk::Framebuffer,
    extent: vk::Extent2D,
    color: vk::Image,
    readback: &'a mut Buffer,
    pipelines: &'a mut PipelineManager,
    frame_sets: [vk::DescriptorSet; 2],
    fog: bool,
}

fn check_particles(
    device: &Rc<Device>,
    allocator: &Rc<vk_mem::Allocator>,
    runner: &Rc<AdhocCommandRunner>,
    descriptors: &Rc<DescriptorManager>,
    manager: &Arc<DynamicUniformBufferManager>,
    shaders: &VulkanShaderCache,
    textures: &mut VulkanTextureStore,
    target: &mut QuadReadback<'_>,
) {
    use crate::rendering::MaterialParams;
    let mut cases = 0;
    for alpha in [0u8, 64, 255] {
        let texture =
            TextureStore::get_or_update_straight(&format!("test::native-particle-{alpha}"), || {
                Some(image::RgbaImage::from_pixel(
                    1,
                    1,
                    image::Rgba([120, 80, 40, alpha]),
                ))
            });
        let source = [120., 80., 40., f64::from(alpha)];
        let diffuse = [160., 64., 192., 128.];
        let source = std::array::from_fn::<_, 4, _>(|i| source[i] * diffuse[i] / (255. * 255.));
        for blend in [
            BlendMode::Additive,
            BlendMode::AlphaBlend,
            BlendMode::SourceDestinationAlpha,
            BlendMode::AlphaScreen,
            BlendMode::ColorScreen,
        ] {
            let simple = !matches!(blend, BlendMode::Additive | BlendMode::AlphaBlend);
            for cull in [CullMode::None, CullMode::Back, CullMode::Front] {
                for depth in [DepthMode::Disabled, DepthMode::TestOnly] {
                    for reference in [-1., 0., 127. / 255., 128. / 255., 1.] {
                        if simple
                            && (alpha != 64
                                || cull != CullMode::Back
                                || depth != DepthMode::TestOnly
                                || reference >= 0.)
                        {
                            continue;
                        }
                        let def = MaterialDef::builder(ShaderProgram::Pal3Particle)
                            .textures_with_samplers(
                                vec![texture.clone()],
                                vec![SamplerDef {
                                    mipmap_mode: MipmapMode::Disabled,
                                    anisotropy: false,
                                    ..SamplerDef::DEFAULT
                                }],
                            )
                            .blend(blend)
                            .depth(depth)
                            .cull(cull)
                            .params(MaterialParams {
                                alpha_ref: reference,
                                ..MaterialParams::default()
                            })
                            .build();
                        let material = Rc::new(VulkanMaterial::new(
                            &def,
                            device,
                            allocator,
                            runner,
                            textures,
                            shaders,
                            descriptors,
                        ));
                        for perspective in [false, true] {
                            let mut native = [[0f32; 4]; 4];
                            for i in 0..4 {
                                native[i][i] = 1.;
                            }
                            let mut frame = DrawFrame::new(allocator, descriptors, manager);
                            frame.prepare_with_quads(
                                &[],
                                &[
                                    (
                                        draw(0.4, def.clone(), native, perspective),
                                        material.clone(),
                                    ),
                                    (
                                        draw(0.6, def.clone(), native, perspective),
                                        material.clone(),
                                    ),
                                ],
                            );
                            for clear_depth in [0.4f32, 0.5, 0.8] {
                                if cases == 0 {
                                    let original = material.params();
                                    let mut changed = original;
                                    changed.alpha_ref = 1.;
                                    material.update_opacity(changed, 1.);
                                    let mut next = DrawFrame::new(allocator, descriptors, manager);
                                    next.prepare_with_quads(
                                        &[],
                                        &[(
                                            draw(0.4, def.clone(), native, perspective),
                                            material.clone(),
                                        )],
                                    );
                                    assert!(
                                        target
                                            .render(&next, clear_depth)
                                            .chunks_exact(4)
                                            .all(|pixel| pixel == [20, 40, 60, 80])
                                    );
                                    material.update_opacity(original, 1.);
                                }
                                let pixels = target.render(&frame, clear_depth);
                                let mut expected = [20u8, 40, 60, 80];
                                let alpha_pass = reference < 0. || source[3] as f32 > reference;
                                for z in [0.4, 0.6] {
                                    if cull == CullMode::Front
                                        || !alpha_pass
                                        || (depth == DepthMode::TestOnly && z >= clear_depth)
                                    {
                                        continue;
                                    }
                                    let dst_alpha = f64::from(expected[3]) / 255.;
                                    for i in 0..4 {
                                        let (source_factor, destination_factor) = match blend {
                                            BlendMode::Additive => (1., 1.),
                                            BlendMode::AlphaBlend => (source[3], 1. - source[3]),
                                            BlendMode::SourceDestinationAlpha => {
                                                (source[3], dst_alpha)
                                            }
                                            BlendMode::AlphaScreen => (source[3], 1. - source[i]),
                                            BlendMode::ColorScreen => (source[i], 1. - source[i]),
                                            _ => unreachable!(),
                                        };
                                        expected[i] = (source[i] * source_factor * 255.
                                            + f64::from(expected[i]) * destination_factor)
                                            .round()
                                            .clamp(0., 255.)
                                            as u8;
                                    }
                                }
                                for y in 1..3 {
                                    for x in 1..3 {
                                        let actual = &pixels[(y * 4 + x) * 4..(y * 4 + x + 1) * 4];
                                        assert!(
                                            actual
                                                .iter()
                                                .zip(expected)
                                                .all(|(&a, b)| a.abs_diff(b) <= 2),
                                            "particle alpha={alpha} blend={blend:?} cull={cull:?} depth={depth:?} ref={reference} perspective={perspective} clear={clear_depth} actual={actual:?} expected={expected:?}"
                                        );
                                    }
                                }
                                cases += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    eprintln!("PASS: {cases} particle Vulkan blend/alpha/depth/cull/projection readbacks");
}

fn check_scatter_retained_depth(
    device: &Rc<Device>,
    allocator: &Rc<vk_mem::Allocator>,
    runner: &Rc<AdhocCommandRunner>,
    descriptors: &Rc<DescriptorManager>,
    manager: &Arc<DynamicUniformBufferManager>,
    shaders: &VulkanShaderCache,
    textures: &mut VulkanTextureStore,
    target: &mut QuadReadback<'_>,
    depth_view: &ImageView,
    depth_format: vk::Format,
    shadow: &super::super::shadow_map::ShadowMap,
) {
    use super::super::light_scatter::LightScatterPass;
    use super::super::render_pass::SceneSplit;
    use crate::{
        math::{Mat44, Rect},
        rendering::SimpleMaterialDef,
        scene::Camera,
    };

    let def = SimpleMaterialDef::create_with_image(
        "test::scatter_sky",
        Some(image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([255, 0, 0, 255]),
        )),
    )
    .with_depth(DepthMode::Skybox)
    .with_cull(CullMode::None);
    let material = Rc::new(VulkanMaterial::new(
        &def,
        device,
        allocator,
        runner,
        textures,
        shaders,
        descriptors,
    ));
    let vertices = [
        (-1., -1.),
        (1., -1.),
        (-1., 1.),
        (-1., 1.),
        (1., -1.),
        (1., 1.),
    ]
    .into_iter()
    .flat_map(|(x, y)| {
        [x * 10_000., y * 10_000., -10_000_f32, 0.5, 0.5]
            .into_iter()
            .flat_map(f32::to_le_bytes)
    })
    .collect();
    let sky = Rc::new(
        VulkanRenderObject::new(
            VertexBuffer::new_with_data_blob(
                VertexComponents::POSITION | VertexComponents::TEXCOORD,
                vertices,
            ),
            (0..6).collect(),
            material,
            false,
            allocator,
            runner,
            manager,
            descriptors,
        )
        .unwrap(),
    );
    let identity = Mat44::new_identity();
    let mut draws = DrawFrame::new(allocator, descriptors, manager);
    draws.prepare_visible_with_quads(
        &[(sky.clone(), PerInstanceUniformBuffer::_new(&identity))],
        &[],
        &[],
        &[],
    );
    let camera = Camera::new_with_params(0.5, 1.0, 10.0, 5000.0);
    let frame = PerFrameUniformBuffer::new(&identity, camera.projection_matrix())
        .for_harbor_scatter(camera.near_clip());
    let mut scatter = LightScatterPass::new(
        device.clone(),
        allocator,
        descriptors,
        vk::Format::R8G8B8A8_UNORM,
        depth_format,
        std::slice::from_ref(depth_view),
        shadow,
        target.extent,
        target.extent,
        target.render_pass.vk_render_pass(),
    )
    .unwrap();
    let rect = Rect::new(
        0.0,
        0.0,
        target.extent.width as f32,
        target.extent.height as f32,
    );
    let clear = [vk::ClearValue {
        color: vk::ClearColorValue { float32: [0.; 4] },
    }];
    let split_pass = |split| {
        RenderPass::for_scene_split(
            device.clone(),
            vk::Format::R8G8B8A8_UNORM,
            depth_format,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            split,
        )
        .unwrap()
    };
    let capture = split_pass(SceneSplit::Capture);
    let composite = split_pass(SceneSplit::Composite);
    let framebuffer = target.framebuffer;
    let extent = target.extent;
    let record_scatter = |scatter: &mut LightScatterPass, cb| {
        scatter.record(
            cb,
            0,
            rect,
            &[0.5, 0.5, 0.9, 0.12, 0., 0., 1., 1.],
            &frame,
            std::slice::from_ref(&sky),
            &[],
            &draws,
            &clear,
        )
    };
    for (depth, expected_red) in [(0.9, 20u8), (1.0, 96u8)] {
        target.render_with(depth, |_, _, _| {});
        runner
            .run_commands_one_shot(|_, cb| record_scatter(&mut scatter, *cb))
            .unwrap();
        let pixels = target.render_with(1., |_, cb, _| scatter.composite(cb, 0));
        let in_place = target.render_with_pass(depth, capture.vk_render_pass(), |dev, cb, _| {
            unsafe { dev.vk_device().cmd_end_render_pass(cb) };
            record_scatter(&mut scatter, cb);
            composite.begin_scene_composite(cb, framebuffer, extent);
            scatter.composite(cb, 0);
        });
        assert_eq!(
            in_place, pixels,
            "in-place scatter differs at depth {depth}"
        );
        for pixel in pixels.chunks_exact(4) {
            assert!(
                pixel[0].abs_diff(expected_red) <= 1,
                "depth={depth}: {pixel:?}"
            );
            assert_eq!(pixel[1..3], [40, 60]);
        }
    }
}

impl QuadReadback<'_> {
    fn render(&mut self, frame: &DrawFrame, depth: f32) -> Vec<u8> {
        let frame_set = self.frame_sets[usize::from(self.fog)];
        self.render_with(depth, |device, cb, pipelines| {
            frame.record_quads_with_frame_set(device, cb, pipelines, Some(frame_set));
        })
    }

    fn render_with(
        &mut self,
        depth: f32,
        record: impl FnMut(&Device, vk::CommandBuffer, &mut PipelineManager),
    ) -> Vec<u8> {
        self.render_with_pass(depth, self.render_pass.vk_render_pass(), record)
    }

    fn render_with_pass(
        &mut self,
        depth: f32,
        pass: vk::RenderPass,
        mut record: impl FnMut(&Device, vk::CommandBuffer, &mut PipelineManager),
    ) -> Vec<u8> {
        self.runner
            .run_commands_one_shot(|dev, cb| unsafe {
                let device = dev.vk_device();
                let clears = [
                    vk::ClearValue {
                        color: vk::ClearColorValue {
                            float32: [20. / 255., 40. / 255., 60. / 255., 80. / 255.],
                        },
                    },
                    vk::ClearValue {
                        depth_stencil: vk::ClearDepthStencilValue { depth, stencil: 0 },
                    },
                ];
                device.cmd_begin_render_pass(
                    *cb,
                    &vk::RenderPassBeginInfo::default()
                        .render_pass(pass)
                        .framebuffer(self.framebuffer)
                        .render_area(vk::Rect2D {
                            offset: vk::Offset2D::default(),
                            extent: self.extent,
                        })
                        .clear_values(&clears),
                    vk::SubpassContents::INLINE,
                );
                device.cmd_set_viewport(
                    *cb,
                    0,
                    &[vk::Viewport::default()
                        .width(self.extent.width as f32)
                        .height(self.extent.height as f32)
                        .max_depth(1.)],
                );
                record(dev, *cb, self.pipelines);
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
                device.cmd_copy_image_to_buffer(
                    *cb,
                    self.color,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    self.readback.vk_buffer(),
                    &[vk::BufferImageCopy::default()
                        .image_subresource(
                            vk::ImageSubresourceLayers::default()
                                .aspect_mask(vk::ImageAspectFlags::COLOR)
                                .layer_count(1),
                        )
                        .image_extent(vk::Extent3D {
                            width: self.extent.width,
                            height: self.extent.height,
                            depth: 1,
                        })],
                );
            })
            .unwrap();
        self.readback
            .read_into_vec((self.extent.width * self.extent.height * 4) as usize)
    }
}

fn check_pal3_geometry(
    device: &Rc<Device>,
    allocator: &Rc<vk_mem::Allocator>,
    runner: &Rc<AdhocCommandRunner>,
    descriptors: &Rc<DescriptorManager>,
    manager: &Arc<DynamicUniformBufferManager>,
    shaders: &VulkanShaderCache,
    textures: &mut VulkanTextureStore,
    target: &mut QuadReadback<'_>,
) {
    use crate::{
        comdef::IEntityExt,
        math::{Mat44, Transform, Vec3},
        rendering::LightMapMaterialDef,
        scene::{Camera, CoreEntity, Pal3Fog, SceneLightShading},
    };
    use image::{DynamicImage, ImageFormat, RgbaImage};
    use std::io::Cursor;

    let base = LightMapMaterialDef::create_pal3(
        ["test::pal3-atlas", "test::pal3-baked-diffuse"],
        |name| {
            let (width, pixels) = if name == "test::pal3-atlas" {
                (2, vec![64, 128, 255, 255, 255, 0, 0, 255])
            } else {
                (
                    4,
                    vec![
                        200, 80, 40, 250, 200, 80, 40, 128, 200, 80, 40, 64, 0, 0, 0, 0,
                    ],
                )
            };
            let mut png = Cursor::new(Vec::new());
            DynamicImage::ImageRgba8(RgbaImage::from_raw(width, 1, pixels).unwrap())
                .write_to(&mut png, ImageFormat::Png)
                .unwrap();
            png.set_position(0);
            Some(png)
        },
    )
    .with_cull(CullMode::None);
    let mut params = *base.params();
    params.tint = [0.5, 1., 0.25, 1.];
    params.ambient = [0.5, 0.5, 0.5, 1.];
    params.emissive = [0.1, 0., 0., 1.];
    let base = base.with_params(params);
    let identity = Mat44::new_identity();
    let mut per_frame = PerFrameUniformBuffer::new(&identity, &identity);
    per_frame.set_lighting([0.1, 0., 0.], &[]);
    per_frame.set_pal3_emissive_factor(0.5);
    let mut ubo = Buffer::new_dynamic_buffer_with_data(
        allocator,
        BufferType::Uniform,
        std::slice::from_ref(&per_frame),
    )
    .unwrap();
    let frame_sets = descriptors
        .allocate_per_frame_descriptor_sets(std::slice::from_ref(&ubo))
        .unwrap();
    let strongest = SceneLightShading {
        position: Vec3::new(0., 0., 1000.),
        diffuse: [0.2, 0.4, 0.6],
        ambient: [0.1, 0.2, 0.1],
        attenuation: [2., 0., 0.],
        affects_pal3_lightmap: true,
    };
    let mut lights = vec![
        SceneLightShading {
            diffuse: [0.45, 0.01, 0.01],
            ambient: [0.8; 3],
            ..strongest
        };
        16
    ];
    lights.push(SceneLightShading {
        diffuse: [2.; 3],
        affects_pal3_lightmap: false,
        ..strongest
    });
    lights.push(strongest);
    let mut render = |base: &MaterialDef, mode, u, normal_z, lights: &[_], (elapsed_ms, fog)| {
        per_frame.set_pal3_fog(fog);
        ubo.copy_memory_from(std::slice::from_ref(&per_frame));
        let baked = base.program() == ShaderProgram::Pal3Lightmap;
        let packed = base.program() == ShaderProgram::Pal3Geom;
        let lit = !matches!(
            base.builtin_program(),
            Some(
                ShaderProgram::TexturedNoLight
                    | ShaderProgram::Pal3aShadow
                    | ShaderProgram::Pal3SceneSprite
            )
        );
        let mut world = identity;
        if !baked {
            world[2][2] = 2.;
        }
        let mut components = VertexComponents::POSITION | VertexComponents::TEXCOORD;
        if lit {
            components |= VertexComponents::NORMAL;
        }
        let mut vertices = VertexBuffer::new(
            components
                | if baked {
                    VertexComponents::TEXCOORD2
                } else if packed {
                    VertexComponents::DIFFUSE_ARGB
                } else {
                    VertexComponents::empty()
                },
            6,
        );
        for (i, (x, y)) in [
            (-1., -1.),
            (1., -1.),
            (-1., 1.),
            (-1., 1.),
            (1., -1.),
            (1., 1.),
        ]
        .into_iter()
        .enumerate()
        {
            use crate::math::Vec2;
            vertices.set_component(i, VertexComponents::POSITION, |out: &mut Vec3| {
                *out = Vec3::new(x, y, 0.)
            });
            if lit {
                vertices.set_component(i, VertexComponents::NORMAL, |out: &mut Vec3| {
                    *out = Vec3::new(0., 0., normal_z)
                });
            }
            vertices.set_component(i, VertexComponents::TEXCOORD, |out: &mut Vec2| {
                *out = Vec2::new(u, 0.5)
            });
            if baked {
                vertices.set_component(i, VertexComponents::TEXCOORD2, |out: &mut Vec2| {
                    *out = Vec2::new(-0.25, 0.5)
                });
            } else if packed {
                vertices.set_component(i, VertexComponents::DIFFUSE_ARGB, |out: &mut u32| {
                    *out = 0xff8040c0
                });
            }
        }
        let mut coverage = *base.params();
        coverage.alpha_ref = 245. / 255.;
        let passes = if mode == BlendMode::AlphaTest {
            vec![
                base.clone()
                    .with_blend(BlendMode::AlphaTest)
                    .with_params(coverage),
                base.clone().with_blend(BlendMode::AlphaBlend),
            ]
        } else {
            vec![base.clone().with_blend(mode)]
        };
        let mut objects = vec![];
        for definition in passes {
            let mut params = *definition.params();
            let opacity = params.pal3_node_opacity.take();
            let material = Rc::new(VulkanMaterial::new(
                &definition.with_params(params),
                device,
                allocator,
                runner,
                textures,
                shaders,
                descriptors,
            ));
            let object = Rc::new(
                VulkanRenderObject::new(
                    vertices.clone(),
                    (0..6).collect(),
                    material.clone(),
                    false,
                    allocator,
                    runner,
                    manager,
                    descriptors,
                )
                .unwrap(),
            );
            if let Some(opacity) = opacity {
                object.set_pal3_node_opacity(opacity);
            }
            objects.push(object);
        }
        if base.program() == ShaderProgram::Pal3SceneSprite {
            let mut camera = Camera::new();
            let anchor = Vec3::new(7., 2., 0.);
            camera
                .transform_mut()
                .set_position(&Vec3::new(100., 2., 0.))
                .look_at(&anchor);
            let sprite = CoreEntity::create("fire".into(), true);
            sprite.transform().borrow_mut().set_position(&anchor);
            sprite.update_world_transform(&Transform::new());
            let mut component = RenderingComponent::new();
            component.push_render_object(RenderObjectHandle::from_vulkan(objects[0].clone()));
            sprite.set_rendering_component(Some(Rc::new(component)));

            let mut scratch = super::super::culling::FrameScratch::new();
            let sun = Vec3::new(1., 1., 0.);
            scratch.bucketize_visible(
                &[sprite],
                &camera,
                true,
                Some(sun),
                None,
                1.0,
                crate::scene::WaterReflectionScope::Full,
            );
            let [(_, billboard)] = scratch.visible_for_prepare.as_slice() else {
                panic!("visible flame did not reach draw preparation");
            };
            let in_view = Mat44::multiplied(
                &Mat44::inversed(camera.transform().matrix()),
                billboard.model(),
            );
            for row in 0..3 {
                for col in 0..3 {
                    let expected = if row == col { 1. } else { 0. };
                    assert!((in_view[row][col] - expected).abs() < 1e-5);
                }
            }
            assert!((in_view[2][3] + 93.).abs() < 1e-3);
            let (_, _, volumes) = super::super::culling::compute_cascades(&camera, sun).unwrap();
            scratch.cull_shadow_casters(&volumes);
            assert!(scratch.shadow_for_prepare.is_empty());
        }
        let mut frame = DrawFrame::new(allocator, descriptors, manager);
        frame.set_elapsed_ms(elapsed_ms);
        let visible: Vec<_> = objects
            .iter()
            .map(|object| (object.clone(), PerInstanceUniformBuffer::_new(&world)))
            .collect();
        frame.prepare_visible_with_quads(&visible, &[], &[], lights);
        target.render_with(1., |device, cb, pipelines| {
            for object in &objects {
                let material = object.material_rc();
                let pipeline = pipelines.create_pipeline_if_not_exist(material);
                device.cmd_bind_pipeline(
                    cb,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline.vk_pipeline(),
                );
                device.cmd_bind_vertex_buffers(cb, 0, &[frame.vertex_buffer(object)], &[0]);
                device.cmd_bind_descriptor_sets(
                    cb,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline.pipeline_layout().vk_pipeline_layout(),
                    0,
                    &[
                        frame_sets[0],
                        frame.descriptor_set(),
                        frame.texture_set(object),
                        frame.material_descriptor_set(material),
                    ],
                    &[frame.get_offset(object.dub_index()) as u32],
                );
                unsafe { device.vk_device().cmd_draw(cb, 6, 1, 0, 0) };
            }
        })
    };
    for (u, mode, lit, normal_z, expected) in [
        (
            1.125,
            BlendMode::AlphaTest,
            false,
            1.,
            [100_u8, 80, 80, 250],
        ),
        (1.375, BlendMode::AlphaTest, false, 1., [60, 60, 70, 168]),
        (1.375, BlendMode::Opaque, false, 1., [100, 80, 80, 255]),
        (1.375, BlendMode::Opaque, true, 1., [180, 128, 80, 255]),
        (1.375, BlendMode::AlphaTest, true, 1., [180, 128, 80, 255]),
        (1.375, BlendMode::Opaque, true, -1., [160, 96, 80, 255]),
        (1.625, BlendMode::Screen, true, 1., [112, 107, 121, 168]),
        (1.625, BlendMode::Additive, true, 1., [120, 120, 140, 208]),
    ] {
        let pixels = render(
            &base,
            mode,
            u,
            normal_z,
            if lit { &lights } else { &[] },
            (0, None),
        );
        for pixel in pixels.chunks_exact(4) {
            assert!(
                pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 1),
                "u={u} mode={mode:?} lit={lit} normal={normal_z} actual={pixel:?} expected={expected:?}"
            );
        }
    }

    let unbaked = MaterialDef::builder(ShaderProgram::Pal3Geom)
        .textures_with_samplers(vec![base.textures()[1].clone()], vec![SamplerDef::DEFAULT])
        .params(crate::rendering::MaterialParams {
            emissive: [0.1, 0.2, 0.3, 1.],
            pal3_light_sample: Some([0.; 3]),
            ..*base.params()
        })
        .build()
        .with_cull(CullMode::None);
    let scene_lights = [
        SceneLightShading {
            // Distance is 500 in the scaled mesh's space, giving attenuation 1/2.
            attenuation: [1., 0., 4e-6],
            affects_pal3_lightmap: false,
            ..strongest
        },
        SceneLightShading {
            diffuse: [0., 0.2, 0.],
            ambient: [0., 0., 0.2],
            attenuation: [1., 0., 0.],
            affects_pal3_lightmap: false,
            ..strongest
        },
    ];
    for (u, count, vertex_color, expected) in [
        (1.125, 0, false, [20_u8, 8, 6, 250]),
        (1.125, 1, false, [35, 24, 10, 250]),
        (1.125, 2, false, [55, 40, 20, 250]),
        (1.375, 0, false, [20, 24, 33, 168]),
        (1.875, 0, false, [20, 40, 60, 80]),
        (1.125, 2, true, [100, 20, 30, 250]),
    ] {
        let material = unbaked
            .clone()
            .with_params(crate::rendering::MaterialParams {
                pal3_vertex_color: vertex_color,
                ..*unbaked.params()
            });
        let pixels = render(
            &material,
            BlendMode::AlphaTest,
            u,
            0.5,
            &scene_lights[..count],
            (0, None),
        );
        for pixel in pixels.chunks_exact(4) {
            assert!(
                pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 1),
                "u={u} count={count} vertex_color={vertex_color} actual={pixel:?} expected={expected:?}"
            );
        }
    }
    let second = TextureStore::get_or_update_straight("test::pal3-animated-diffuse", || {
        RgbaImage::from_raw(1, 1, vec![100, 200, 40, 128])
    });
    let animated = unbaked
        .clone()
        .with_texture_animation(crate::rendering::TextureAnimation {
            slot: 0,
            frame_ms: 50.try_into().unwrap(),
            frames: vec![second].into(),
        });
    for (time, expected) in [
        (49, [20_u8, 8, 6, 250]),
        (50, [15, 30, 33, 168]),
        (100, [20, 8, 6, 250]),
    ] {
        let pixels = render(
            &animated,
            BlendMode::AlphaTest,
            1.125,
            0.5,
            &[],
            (time, None),
        );
        for pixel in pixels.chunks_exact(4) {
            assert!(
                pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 1),
                "at {time} ms: actual={pixel:?} expected={expected:?}"
            );
        }
    }

    let colored = unbaked
        .clone()
        .with_params(crate::rendering::MaterialParams {
            pal3_vertex_color: true,
            ..*unbaked.params()
        });
    for (definition, opacity, time, expected) in [
        (&base, 0., 0, [20u8, 40, 60, 80]),
        (&base, 0.5, 0, [59, 60, 70, 166]),
        (&base, 1., 0, [100, 80, 80, 250]),
        (&unbaked, 0.5, 0, [20, 24, 34, 166]),
        (&colored, 0., 0, [100, 20, 30, 250]),
        (&animated, 0.5, 50, [17, 35, 46, 124]),
    ] {
        let material = definition
            .clone()
            .with_params(crate::rendering::MaterialParams {
                pal3_node_opacity: Some(opacity),
                ..*definition.params()
            });
        let pixels = render(
            &material,
            BlendMode::AlphaTest,
            1.125,
            0.5,
            &[],
            (time, None),
        );
        for pixel in pixels.chunks_exact(4) {
            assert!(
                pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 1),
                "program={:?} opacity={opacity} time={time}: {pixel:?} != {expected:?}",
                definition.program()
            );
        }
    }

    let height = Pal3Fog::Height {
        color: [1., 0., 0.],
        plane_offset: 50.,
        affects_vertex_color: false,
    };
    let depth = Pal3Fog::Depth {
        color: [1., 0., 0.],
        start: -100.,
        end: 100.,
        strength: 0.5,
    };
    let cvd = MaterialDef::builder(ShaderProgram::Pal3Prop)
        .textures_with_samplers(vec![base.textures()[1].clone()], vec![SamplerDef::DEFAULT])
        .params(crate::rendering::MaterialParams {
            emissive: [0.05, 0.1, 0.15, 1.],
            ..*base.params()
        })
        .build()
        .with_cull(CullMode::None);
    for (definition, clear) in [
        (&base, [100u8, 80, 80]),
        (&unbaked, [20, 8, 6]),
        (&cvd, [20, 8, 6]),
    ] {
        for (fog, exempt, visibility) in [
            (Some(height), false, 0.5),
            (Some(depth), false, 0.125),
            (Some(depth), true, 1.),
            (None, false, 1.),
        ] {
            let material = definition
                .clone()
                .with_params(crate::rendering::MaterialParams {
                    fog_exempt: exempt,
                    ..*definition.params()
                });
            let pixels = render(&material, BlendMode::AlphaTest, 1.125, 0.5, &[], (0, fog));
            let rgb = std::array::from_fn::<_, 3, _>(|channel| {
                let fog = if channel == 0 { 255. } else { 0. };
                (fog * (1. - visibility) + f32::from(clear[channel]) * visibility).round() as u8
            });
            for pixel in pixels.chunks_exact(4) {
                assert!(
                    pixel[..3].iter().zip(rgb).all(|(&a, b)| a.abs_diff(b) <= 3) && pixel[3] == 250,
                    "{fog:?} exempt={exempt}: {pixel:?} != {rgb:?}"
                );
            }
        }
    }
    let blended_cvd = render(
        &cvd,
        BlendMode::AlphaTest,
        1.375,
        0.5,
        &[],
        (0, Some(height)),
    );
    let expected = [79u8, 22, 33, 168];
    for pixel in blended_cvd.chunks_exact(4) {
        assert!(
            pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 2),
            "fogged CVD coverage: {pixel:?} != {expected:?}"
        );
    }
    let shadow_texture = TextureStore::get_or_update_straight("test::pal3a-blob", || {
        RgbaImage::from_raw(2, 1, vec![90, 120, 150, 0, 210, 160, 40, 255])
    });
    let shadow = MaterialDef::builder(ShaderProgram::Pal3aShadow)
        .textures(vec![shadow_texture])
        .cull(CullMode::None)
        .build();
    for (u, fog, expected) in [
        (0.25, None, [90u8, 120, 150, 0]),
        (0.5, None, [85, 90, 78, 104]),
        (0.75, None, [20, 40, 60, 80]),
        (0.25, Some(height), [90, 120, 150, 0]),
        (0.25, Some(depth), [234, 15, 19, 0]),
        (0.5, Some(depth), [131, 29, 36, 104]),
        (0.75, Some(depth), [20, 40, 60, 80]),
    ] {
        let pixels = render(&shadow, BlendMode::InverseAlphaBlend, u, 1., &[], (0, fog));
        for pixel in pixels.chunks_exact(4) {
            assert!(
                pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 1),
                "PAL3A blob at u={u}: {pixel:?} != {expected:?}"
            );
        }
    }
    let overlay = shadow
        .clone()
        .with_params(crate::rendering::MaterialParams {
            fog_exempt: true,
            ..*shadow.params()
        });
    for (u, expected) in [(0.25, [20u8, 40, 60, 80]), (0.75, [210, 160, 40, 255])] {
        let pixels = render(
            &overlay,
            BlendMode::AlphaBlend,
            u,
            1.,
            &[],
            (0, Some(depth)),
        );
        for pixel in pixels.chunks_exact(4) {
            assert!(
                pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 1),
                "PAL3A frame blend under fog: {pixel:?} != {expected:?}"
            );
        }
    }

    let scene_sprite = shadow.with_program(ShaderProgram::Pal3SceneSprite);
    // Sample straight RGBA between an invisible and an opaque texel, then add SRCALPHA*RGB.
    let pixels = render(
        &scene_sprite,
        BlendMode::Additive,
        0.5,
        1.,
        &[],
        (0, Some(depth)),
    );
    let expected = [95u8, 110, 108, 144];
    for pixel in pixels.chunks_exact(4) {
        assert!(
            pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 1),
            "PAL3 scene sprite: {pixel:?} != {expected:?}"
        );
    }

    let colored = unbaked
        .clone()
        .with_params(crate::rendering::MaterialParams {
            pal3_vertex_color: true,
            ..*unbaked.params()
        });
    for (affects_vertex_color, expected) in
        [(false, [100u8, 20, 30, 250]), (true, [178, 10, 15, 250])]
    {
        let fog = Pal3Fog::Height {
            color: [1., 0., 0.],
            plane_offset: 50.,
            affects_vertex_color,
        };
        let pixels = render(
            &colored,
            BlendMode::AlphaTest,
            1.125,
            0.5,
            &[],
            (0, Some(fog)),
        );
        for pixel in pixels.chunks_exact(4) {
            assert!(
                pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 2),
                "vertex color fog={affects_vertex_color}: {pixel:?} != {expected:?}"
            );
        }
    }
    descriptors.free_per_frame_descriptor_sets(&frame_sets);
}

fn check_dual_uv(
    device: &Rc<Device>,
    allocator: &Rc<vk_mem::Allocator>,
    runner: &Rc<AdhocCommandRunner>,
    descriptors: &Rc<DescriptorManager>,
    manager: &Arc<DynamicUniformBufferManager>,
    shaders: &VulkanShaderCache,
    textures: &mut VulkanTextureStore,
    target: &mut QuadReadback<'_>,
) {
    use crate::{comdef::IEntityExt, math::Mat44, rendering::MaterialParams, scene::CoreEntity};

    let mask = TextureStore::get_or_update_straight("test::dual-uv-mask", || {
        image::RgbaImage::from_raw(2, 1, vec![255, 0, 0, 128, 0, 255, 0, 64])
    });
    let circle = TextureStore::get_or_update_straight("test::dual-uv-circle", || {
        image::RgbaImage::from_raw(2, 1, vec![255, 0, 255, 255, 200, 100, 50, 192])
    });
    for (offset, normal_z, clear_depth, passes, fog, fog_exempt) in [
        (0., 1f32, 1., 1, false, false),
        (0.5, 1., 1., 1, false, false),
        (0., -1., 1., 1, false, false),
        (0., 1., 0.25, 1, false, false),
        (0., 1., 1., 2, false, false),
        (0., 1., 1., 1, true, false),
        (0., 1., 1., 1, true, true),
    ] {
        let mut per_frame =
            PerFrameUniformBuffer::new(&Mat44::new_identity(), &Mat44::new_identity());
        per_frame.set_lighting([0.1, 0.2, 0.3], &[]);
        per_frame.set_sun(Some(([0., 0., 1.], [0.4, 0.2, 0.1])));
        per_frame.set_fog(fog.then_some(([0.2, 0.3, 0.4], -1., 0.)));
        let ubos =
            [
                Buffer::new_dynamic_buffer_with_data(allocator, BufferType::Uniform, &[per_frame])
                    .unwrap(),
            ];
        let frame_sets = descriptors
            .allocate_per_frame_descriptor_sets(&ubos)
            .unwrap();
        let definition = MaterialDef::builder(ShaderProgram::TexturedDualUv)
            .textures(vec![mask.clone(), circle.clone()])
            .blend(BlendMode::Additive)
            .depth(DepthMode::TestOnly)
            .cull(CullMode::None)
            .params(MaterialParams {
                tint: [0.8, 0.5, 1., 0.5],
                uv_offset: [offset, 0.],
                fog_exempt,
                ..Default::default()
            })
            .build();
        let material = Rc::new(VulkanMaterial::new(
            &definition,
            device,
            allocator,
            runner,
            textures,
            shaders,
            descriptors,
        ));
        let mut bytes = vec![];
        for (x, y) in [
            (-1., -1.),
            (1., -1.),
            (-1., 1.),
            (-1., 1.),
            (1., -1.),
            (1., 1.),
        ] {
            for value in [x, y, 0.5, 0., 0., normal_z, 0.25, 0.5, 0.75, 0.5] {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        let object = Rc::new(
            VulkanRenderObject::new(
                VertexBuffer::new_with_data_blob(
                    VertexComponents::POSITION
                        | VertexComponents::NORMAL
                        | VertexComponents::TEXCOORD
                        | VertexComponents::TEXCOORD2,
                    bytes,
                ),
                (0..6).collect(),
                material.clone(),
                false,
                allocator,
                runner,
                manager,
                descriptors,
            )
            .unwrap(),
        );
        let entity = CoreEntity::create("dual UV GPU".into(), true);
        let mut component = RenderingComponent::new();
        component.push_render_object(RenderObjectHandle::from_vulkan(object.clone()));
        entity.set_rendering_component(Some(Rc::new(component)));
        let mut frame = DrawFrame::new(allocator, descriptors, manager);
        frame.prepare(&[entity]);
        let pixels = target.render_with(clear_depth, |device, cb, pipelines| {
            let pipeline = pipelines.create_pipeline_if_not_exist(&material);
            device.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, pipeline.vk_pipeline());
            device.cmd_bind_vertex_buffers(cb, 0, &[frame.vertex_buffer(&object)], &[0]);
            device.cmd_bind_descriptor_sets(
                cb,
                vk::PipelineBindPoint::GRAPHICS,
                pipeline.pipeline_layout().vk_pipeline_layout(),
                0,
                &[
                    frame_sets[0],
                    frame.descriptor_set(),
                    object.vk_descriptor_set(),
                    frame.material_descriptor_set(&material),
                ],
                &[frame.get_offset(object.dub_index()) as u32],
            );
            unsafe {
                for _ in 0..passes {
                    device.vk_device().cmd_draw(cb, 6, 1, 0, 0);
                }
            }
        });
        let lighting = if normal_z > 0. {
            [0.5, 0.4, 0.4]
        } else {
            [0.1, 0.2, 0.3]
        };
        let alpha = if offset == 0. { 128. } else { 64. } / 255. * 192. / 255. * 0.5;
        let mut expected = [20u8, 40, 60, 80];
        if clear_depth > 0.5 {
            for _ in 0..passes {
                for i in 0..3 {
                    let mut rgb = [200., 100., 50.][i] * [0.8, 0.5, 1.][i] * lighting[i];
                    if fog && !fog_exempt {
                        rgb = (rgb + [0.2, 0.3, 0.4][i] * 255.) * 0.5;
                    }
                    expected[i] = (f64::from(expected[i]) + rgb * alpha).round() as u8;
                }
            }
        }
        for pixel in pixels.chunks_exact(4) {
            assert!(
                pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= 1),
                "offset={offset} normal_z={normal_z} depth={clear_depth} passes={passes} fog={fog} exempt={fog_exempt} actual={pixel:?} expected={expected:?}"
            );
        }
        descriptors.free_per_frame_descriptor_sets(&frame_sets);
    }
}

fn check_grass(
    device: &Rc<Device>,
    allocator: &Rc<vk_mem::Allocator>,
    runner: &Rc<AdhocCommandRunner>,
    descriptors: &Rc<DescriptorManager>,
    manager: &Arc<DynamicUniformBufferManager>,
    shaders: &VulkanShaderCache,
    textures: &mut VulkanTextureStore,
    target: &mut QuadReadback<'_>,
    shadow: &super::super::shadow_map::ShadowMap,
    static_unshadowed: bool,
) {
    use super::super::shadow_map::CASCADE_COUNT;
    use crate::{math::Mat44, rendering::GrassMaterialDef};
    let definition = GrassMaterialDef::create_with_image(
        "test::grass::atlas",
        image::RgbaImage::from_raw(2, 1, vec![200, 140, 100, 64, 120, 100, 60, 96]),
        BlendMode::AlphaTest,
        [1.0, 1.0, 1.0, 1.5],
        0.75,
        2.0,
    );
    let mut params = *definition.params();
    if static_unshadowed {
        params.ambient_floor = 1.0;
    }
    let definition = definition.with_params(params);
    let material = Rc::new(VulkanMaterial::new(
        &definition,
        device,
        allocator,
        runner,
        textures,
        shaders,
        descriptors,
    ));
    let bytes = [
        (-0.5f32, -1.0f32),
        (0.0, -1.0),
        (-0.5, 1.0),
        (-0.5, 1.0),
        (0.0, -1.0),
        (0.0, 1.0),
    ]
    .into_iter()
    .flat_map(|(x, y)| {
        let tip = y > 0.0;
        // Pin one bottom corner with zero weight, the other with atlas V.
        let past_cutoff = !tip && x == 0.0;
        [
            x,
            y,
            0.1,
            0.5,
            if past_cutoff { 0.3 } else { 0.1 },
            if tip || past_cutoff { 1.0 } else { 0.0 },
            1.0,
        ]
        .into_iter()
        .flat_map(f32::to_le_bytes)
    })
    .collect();
    let object = Rc::new(
        VulkanRenderObject::new(
            VertexBuffer::new_with_data_blob(
                VertexComponents::POSITION
                    | VertexComponents::TEXCOORD
                    | VertexComponents::TEXCOORD2,
                bytes,
            ),
            (0..6).collect(),
            material.clone(),
            false,
            allocator,
            runner,
            manager,
            descriptors,
        )
        .unwrap(),
    );
    let identity = Mat44::new_identity();
    let mut caster = identity;
    caster[2][3] = -0.05;
    let mut frame = DrawFrame::new(allocator, descriptors, manager);
    let texture_layout = descriptors.get_vk_descriptor_set_layouts(&material)[2];
    let shadow_pipeline =
        shadow.pipeline_for(ShaderProgram::GrassWind, Some(texture_layout), descriptors);

    let albedo = crate::rendering::SimpleMaterialDef::create_with_image(
        "test::shadow_cutout_uv",
        image::RgbaImage::from_raw(2, 1, vec![255, 255, 255, 0, 255, 255, 255, 255]),
    );
    let cutout_def = MaterialDef::builder(ShaderProgram::Pal5NormalLit)
        .textures(vec![albedo.textures()[0].clone(); 2])
        .blend(BlendMode::AlphaBlend)
        .params(crate::rendering::MaterialParams {
            casts_shadow: true,
            ..Default::default()
        })
        .build();
    let cutout = Rc::new(VulkanMaterial::new(
        &cutout_def,
        device,
        allocator,
        runner,
        textures,
        shaders,
        descriptors,
    ));
    let full_quad = [
        (-1.0f32, -1.0f32),
        (1.0, -1.0),
        (-1.0, 1.0),
        (-1.0, 1.0),
        (1.0, -1.0),
        (1.0, 1.0),
    ];
    let cutout_object = Rc::new(
        VulkanRenderObject::new(
            VertexBuffer::new_with_data_blob(
                VertexComponents::POSITION
                    | VertexComponents::NORMAL
                    | VertexComponents::TANGENT
                    | VertexComponents::TEXCOORD,
                full_quad
                    .into_iter()
                    .flat_map(|(x, y)| {
                        [x, y, 0.1, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 0.25, 0.5]
                            .into_iter()
                            .flat_map(f32::to_le_bytes)
                    })
                    .collect(),
            ),
            (0..6).collect(),
            cutout.clone(),
            false,
            allocator,
            runner,
            manager,
            descriptors,
        )
        .unwrap(),
    );
    let transform_pipeline = shadow.pipeline_for(
        ShaderProgram::Pal5NormalLit,
        Some(descriptors.get_vk_descriptor_set_layouts(&cutout)[2]),
        descriptors,
    );
    if !static_unshadowed {
        use crate::{
            comdef::IEntityExt,
            math::{Transform, Vec3},
            scene::{Camera, CoreEntity},
        };
        let mut camera = Camera::new();
        camera.set_orthographic(2.0);
        camera.set_clip_planes(0.1, 10.0);
        let entity = CoreEntity::create("off-camera cutout caster".into(), true);
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(5.0, 0.0, -2.0));
        entity.update_world_transform(&Transform::new());
        let mut component = RenderingComponent::new();
        component.push_render_object(RenderObjectHandle::from_vulkan(cutout_object.clone()));
        entity.set_rendering_component(Some(Rc::new(component)));
        let sun = Vec3::new(1.0, 0.0, 0.0);
        let mut scratch = super::super::culling::FrameScratch::new();
        scratch.bucketize_visible(
            &[entity],
            &camera,
            true,
            Some(sun),
            None,
            1.0,
            crate::scene::WaterReflectionScope::Full,
        );
        assert!(scratch.visible_for_prepare.is_empty());
        let (_, _, volumes) = super::super::culling::compute_cascades(&camera, sun).unwrap();
        scratch.cull_shadow_casters(&volumes);
        assert!(
            scratch.shadow_casters[0]
                .iter()
                .any(|obj| Rc::ptr_eq(obj, &cutout_object))
        );
    }

    for (
        time,
        lighting,
        cast_shadow,
        tree_wind,
        uv_shift,
        gain,
        tip_x,
        expected_tip,
        expected_root,
    ) in [
        (
            std::f32::consts::FRAC_PI_4,
            None,
            false,
            false,
            None,
            1.5,
            1,
            [86, 78, 69, 162],
            [86, 78, 69, 162],
        ),
        (
            0.0,
            Some(([0.25, 0.5, 0.75], 0.5)),
            false,
            false,
            None,
            1.5,
            2,
            [29, 49, 60, 162],
            [29, 49, 60, 162],
        ),
        (
            0.0,
            Some(([0.25, 0.5, 0.75], 0.5)),
            true,
            false,
            None,
            1.5,
            2,
            [20, 35, 46, 162],
            [20, 35, 46, 162],
        ),
        (
            0.0,
            Some(([0.25, 0.5, 0.75], 0.5)),
            true,
            true,
            None,
            1.5,
            2,
            [29, 49, 60, 162],
            [20, 35, 46, 162],
        ),
        (
            0.0,
            None,
            false,
            false,
            None,
            1.2,
            2,
            [20, 40, 60, 80],
            [20, 40, 60, 80],
        ),
        (
            0.0,
            Some(([0.25, 0.5, 0.75], 0.5)),
            true,
            false,
            Some(0.0),
            1.5,
            2,
            [29, 49, 60, 162],
            [29, 49, 60, 162],
        ),
        (
            0.0,
            Some(([0.25, 0.5, 0.75], 0.5)),
            true,
            false,
            Some(0.5),
            1.5,
            2,
            [20, 35, 46, 162],
            [20, 35, 46, 162],
        ),
    ] {
        object.set_grass_opacity(gain / 1.5);
        assert_eq!(material.params().tint[3], 1.5);
        let material = object.material();
        let tip_x = if static_unshadowed && !cast_shadow {
            1
        } else {
            tip_x
        };
        // Test the shared depth shader with a stronger wave at the tip:
        // the receiver's tip is no longer covered, but its root still is.
        use crate::{components::billboard::TreeWind, math::Vec3};
        let (shadow_object, shadow_pipeline, shadow_model) = if let Some(shift) = uv_shift {
            cutout_object.set_uv_xform([1.0; 2], [shift, 0.0]);
            (&cutout_object, &transform_pipeline, &identity)
        } else {
            (&object, &shadow_pipeline, &caster)
        };
        let shadow_instance = PerInstanceUniformBuffer::_new(shadow_model).with_tree_wind(
            tree_wind.then_some(TreeWind {
                root: Vec3::new(0., -1., 0.),
                anchor_extent: 0.,
                direction: Vec3::new(0.3, 0., 0.),
            }),
        );
        frame.prepare_visible_with_quads(
            &[(object.clone(), PerInstanceUniformBuffer::_new(&identity))],
            &[(shadow_object.clone(), shadow_instance)],
            &[],
            &[],
        );
        let mut ubo = PerFrameUniformBuffer::new(&identity, &identity);
        ubo.set_lighting([0.1; 3], &[]);
        ubo.set_sun(Some(([0., 1., 0.], [1., 0., 0.])));
        ubo.set_time(time);
        ubo.set_grass_lighting(lighting);
        if cast_shadow {
            let texel = 1.0 / shadow.extent().width as f32;
            ubo.set_shadow(Some((
                [identity; CASCADE_COUNT],
                [10., 20., 30.],
                [1., 0., texel, 1.],
            )));
        }
        let ubos = [
            Buffer::new_dynamic_buffer_with_data(allocator, BufferType::Uniform, &[ubo]).unwrap(),
        ];
        let sets = descriptors
            .allocate_per_frame_descriptor_sets(&ubos)
            .unwrap();
        if cast_shadow {
            runner
                .run_commands_one_shot(|dev, cb| {
                    let clear = [vk::ClearValue {
                        depth_stencil: vk::ClearDepthStencilValue {
                            depth: 1.0,
                            stencil: 0,
                        },
                    }];
                    for cascade in 0..CASCADE_COUNT {
                        let begin = vk::RenderPassBeginInfo::default()
                            .render_pass(shadow.render_pass())
                            .framebuffer(shadow.framebuffer(cascade))
                            .render_area(vk::Rect2D {
                                offset: vk::Offset2D::default(),
                                extent: shadow.extent(),
                            })
                            .clear_values(&clear);
                        dev.cmd_begin_render_pass(*cb, &begin, vk::SubpassContents::INLINE);
                        if cascade == 0 {
                            let (viewport, scissor) =
                                super::super::shadow_map::shadow_raster(shadow.extent().width);
                            unsafe {
                                dev.vk_device().cmd_set_viewport(*cb, 0, &[viewport]);
                                dev.vk_device().cmd_set_scissor(*cb, 0, &[scissor]);
                            }
                            let layout = shadow_pipeline.vk_layout();
                            dev.cmd_bind_pipeline(
                                *cb,
                                vk::PipelineBindPoint::GRAPHICS,
                                shadow_pipeline.vk_pipeline(),
                            );
                            dev.cmd_push_constants(
                                *cb,
                                layout,
                                vk::ShaderStageFlags::VERTEX,
                                0,
                                &0u32.to_ne_bytes(),
                            );
                            dev.cmd_bind_vertex_buffers(
                                *cb,
                                0,
                                &[frame.vertex_buffer(shadow_object)],
                                &[0],
                            );
                            dev.cmd_bind_descriptor_sets(
                                *cb,
                                vk::PipelineBindPoint::GRAPHICS,
                                layout,
                                0,
                                &[
                                    sets[0],
                                    frame.descriptor_set(),
                                    frame.texture_set(shadow_object),
                                    frame.material_descriptor_set(shadow_object.material()),
                                ],
                                &[frame.get_offset(shadow_object.shadow_dub_index()) as u32],
                            );
                            unsafe { dev.vk_device().cmd_draw(*cb, 6, 1, 0, 0) };
                        }
                        dev.cmd_end_render_pass(*cb);
                    }
                })
                .unwrap();
            descriptors.write_shadow_map_binding(&sets, shadow.image_view(), shadow.sampler());
        }
        let pixels = target.render_with(1., |device, cb, pipelines| {
            let pipeline = pipelines.create_pipeline_if_not_exist(material);
            device.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, pipeline.vk_pipeline());
            device.cmd_bind_vertex_buffers(cb, 0, &[frame.vertex_buffer(&object)], &[0]);
            device.cmd_bind_descriptor_sets(
                cb,
                vk::PipelineBindPoint::GRAPHICS,
                pipeline.pipeline_layout().vk_pipeline_layout(),
                0,
                &[
                    sets[0],
                    frame.descriptor_set(),
                    object.vk_descriptor_set(),
                    frame.material_descriptor_set(material),
                ],
                &[frame.get_offset(object.dub_index()) as u32],
            );
            unsafe { device.vk_device().cmd_draw(cb, 6, 1, 0, 0) };
        });
        let pixel = |x: usize, y: usize| &pixels[(y * 4 + x) * 4..][..4];
        for (x, y, expected) in [(tip_x, 0, expected_tip), (1, 3, expected_root)] {
            let actual = pixel(x, y);
            assert!(
                actual
                    .iter()
                    .zip(expected)
                    .all(|(&a, b)| a.abs_diff(b) <= 1),
                "pixel ({x},{y}) at {time}, shadow={cast_shadow}, static_unshadowed={static_unshadowed}, tree_wind={tree_wind}: {actual:?}, expected {expected:?}"
            );
        }
        assert_eq!(pixel(3 - tip_x, 0), [20, 40, 60, 80], "old tip at {time}");
        assert_eq!(
            pixel(2, 3),
            [20, 40, 60, 80],
            "root at {time} crossed the atlas V cutoff"
        );
        descriptors.free_per_frame_descriptor_sets(&sets);
    }
}

fn check_vertex_lighting(
    device: &Rc<Device>,
    allocator: &Rc<vk_mem::Allocator>,
    runner: &Rc<AdhocCommandRunner>,
    descriptors: &Rc<DescriptorManager>,
    manager: &Arc<DynamicUniformBufferManager>,
    shaders: &VulkanShaderCache,
    textures: &mut VulkanTextureStore,
    target: &mut QuadReadback<'_>,
    shadow_map: &super::super::shadow_map::ShadowMap,
    program: ShaderProgram,
) {
    use super::super::uniform_buffers::PerInstanceUniformBuffer;
    use crate::{
        comdef::IEntityExt,
        math::{Mat44, Vec3},
        rendering::MaterialParams,
        scene::CoreEntity,
    };

    let terrain = program == ShaderProgram::TerrainSplat;
    let foliage = program == ShaderProgram::TexturedDynamicLit;
    let skin = program == ShaderProgram::Pal5SkinLit;
    let skin_normal = program == ShaderProgram::Pal5SkinNormalLit;
    if skin {
        use crate::math::Transform;
        use crate::rendering::vulkan::culling::FrameScratch;
        use crate::scene::Camera;

        let mut entity = |program, position, profile| {
            let material = MaterialDef::builder(program)
                .blend(BlendMode::AlphaBlend)
                .params(MaterialParams {
                    emissive: [0.0, 0.0, 0.0, profile],
                    ..Default::default()
                })
                .build();
            let object = Rc::new(
                VulkanRenderObject::new(
                    vertices(0.0),
                    (0..6).collect(),
                    Rc::new(VulkanMaterial::new(
                        &material,
                        device,
                        allocator,
                        runner,
                        textures,
                        shaders,
                        descriptors,
                    )),
                    false,
                    allocator,
                    runner,
                    manager,
                    descriptors,
                )
                .unwrap(),
            );
            let entity = CoreEntity::create("harbor reflection culling GPU".into(), true);
            let mut rendering = RenderingComponent::new();
            rendering.push_render_object(RenderObjectHandle::from_vulkan(object.clone()));
            entity.set_rendering_component(Some(Rc::new(rendering)));
            entity.transform().borrow_mut().set_position(&position);
            entity.update_world_transform(&Transform::new());
            (entity, object)
        };
        let mut camera = Camera::new_with_params(0.5, 4.0 / 3.0, 0.1, 100.0);
        camera
            .transform_mut()
            .set_position(&Vec3::new(0.0, 3.0, 0.0))
            .look_at(&Vec3::new(0.0, -2.0, -10.0));
        let behind_main = Vec3::new(0.0, 3.0, -10.0);
        let (npc, npc_draw) = entity(program, behind_main, 0.0);
        let (other, _) = entity(ShaderProgram::TexturedNoLight, behind_main, 0.0);
        let (water, _) = entity(ShaderProgram::Pal5Water, Vec3::new(0.0, 0.0, -6.0), 3.0);
        let mut frame = FrameScratch::new();
        frame.bucketize_visible(
            &[npc.clone(), other.clone(), water.clone()],
            &camera,
            true,
            None,
            None,
            1.0,
            crate::scene::WaterReflectionScope::Full,
        );
        assert_eq!(
            frame.transparent_ordered.len(),
            1,
            "only water in main view"
        );
        assert_eq!(frame.reflection_only.len(), 1, "only the NPC in reflection");
        assert!(Rc::ptr_eq(&frame.reflection_only[0], &npc_draw));
        assert!(
            frame
                .visible_for_prepare
                .iter()
                .any(|(obj, _)| Rc::ptr_eq(obj, &npc_draw))
        );
        // Gameplay Reflection 2 (TerrainOnly) and Reflection 0-1 (SkyOnly)
        // must exclude non-terrain NPCs/props from reflection_only.
        for (scope, far_scale) in [
            (crate::scene::WaterReflectionScope::TerrainOnly, 0.50),
            (crate::scene::WaterReflectionScope::SkyOnly, 1.0),
        ] {
            frame.bucketize_visible(
                &[npc.clone(), other.clone(), water.clone()],
                &camera,
                true,
                None,
                None,
                far_scale,
                scope,
            );
            assert!(
                frame.reflection_only.is_empty(),
                "{scope:?} must exclude non-terrain NPC from reflection_only"
            );
        }
    }
    let solid_texture = |name, rgba| {
        TextureStore::get_or_update_raw(name, || {
            Some(image::RgbaImage::from_pixel(1, 1, image::Rgba(rgba)))
        })
    };
    // Each test uses a separate Vulkan store, which consumes its CPU image.
    let base_name = if terrain {
        "test::terrain::base"
    } else if foliage {
        "test::tree_lod::base"
    } else if skin {
        "test::pal5_skin::base"
    } else if skin_normal {
        "test::pal5_skin_normal::base"
    } else {
        "test::static_gloss::base"
    };
    let terrain_base = [204., 160., 120.];
    let terrain_overlay = [140., 180., 210.];
    let first = solid_texture(
        base_name,
        if terrain {
            [204, 160, 120, 255]
        } else {
            [100, 60, 30, 255]
        },
    );
    let tint = [0.85, 0.7, 0.5, 1.0];
    let definition = MaterialDef::builder(program)
        .textures(if terrain {
            let second = solid_texture("test::terrain::overlay", [140, 180, 210, 0]);
            let weights = solid_texture("test::terrain::weights", [128, 127, 0, 0]);
            vec![first.clone(), second.clone(), first, second, weights]
        } else if skin_normal {
            // Face the texel normal sideways: only geometry faces the point.
            vec![
                first,
                solid_texture("test::pal5_skin_normal::map", [255, 128, 128, 255]),
            ]
        } else {
            vec![first]
        })
        .params(MaterialParams {
            tint: if terrain { [1.; 4] } else { tint },
            ambient_floor: if foliage { 1. } else { 0. },
            ..Default::default()
        })
        .cull(CullMode::None)
        .build();
    let material = Rc::new(VulkanMaterial::new(
        &definition,
        device,
        allocator,
        runner,
        textures,
        shaders,
        descriptors,
    ));

    let mut bytes = vec![];
    for (x, y) in [
        (-0.01f32, -0.01f32),
        (0.01, -0.01),
        (-0.01, 0.01),
        (-0.01, 0.01),
        (0.01, -0.01),
        (0.01, 0.01),
    ] {
        let (prelight, nz) = if x < 0.0 {
            (0xff4080ffu32, -1.0f32)
        } else {
            (u32::MAX, 1.0)
        };
        bytes.extend([x, y, 0.5].into_iter().flat_map(f32::to_le_bytes));
        if terrain {
            bytes.extend(prelight.to_le_bytes());
        }
        bytes.extend([0.0, 0.0, nz].into_iter().flat_map(f32::to_le_bytes));
        if skin_normal {
            bytes.extend([1.0, 0.0, 0.0].into_iter().flat_map(f32::to_le_bytes));
        }
        bytes.extend([0.5, 0.5].into_iter().flat_map(f32::to_le_bytes));
    }
    let mut components =
        VertexComponents::POSITION | VertexComponents::NORMAL | VertexComponents::TEXCOORD;
    if terrain {
        components |= VertexComponents::DIFFUSE_ARGB;
    }
    if skin_normal {
        components |= VertexComponents::TANGENT;
    }
    let object = Rc::new(
        VulkanRenderObject::new(
            VertexBuffer::new_with_data_blob(components, bytes),
            (0..6).collect(),
            material.clone(),
            false,
            allocator,
            runner,
            manager,
            descriptors,
        )
        .unwrap(),
    );
    let entity = CoreEntity::create("vertex lighting GPU".into(), true);
    let mut component = RenderingComponent::new();
    component.push_render_object(RenderObjectHandle::from_vulkan(object.clone()));
    entity.set_rendering_component(Some(Rc::new(component)));
    let mut frame = DrawFrame::new(allocator, descriptors, manager);
    frame.prepare(std::slice::from_ref(&entity));

    let mut projection = Mat44::new_identity();
    projection[0][0] = 100.0;
    projection[1][1] = 100.0;
    let sun = [1.0, 0.5, 0.25];
    runner
        .run_commands_one_shot(|dev, cb| unsafe {
            let clear = [vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue {
                    depth: 0.0,
                    stencil: 0,
                },
            }];
            for cascade in 0..super::super::shadow_map::CASCADE_COUNT {
                let begin = vk::RenderPassBeginInfo::default()
                    .render_pass(shadow_map.render_pass())
                    .framebuffer(shadow_map.framebuffer(cascade))
                    .render_area(vk::Rect2D {
                        offset: vk::Offset2D::default(),
                        extent: shadow_map.extent(),
                    })
                    .clear_values(&clear);
                dev.vk_device()
                    .cmd_begin_render_pass(*cb, &begin, vk::SubpassContents::INLINE);
                dev.vk_device().cmd_end_render_pass(*cb);
            }
        })
        .unwrap();
    if skin {
        use super::super::swapchain::SwapChain;

        let split = definition
            .clone()
            .with_blend(BlendMode::AlphaBlend)
            .with_depth(DepthMode::TestOnlyLessEqual)
            .with_params(MaterialParams {
                pal5_skin_alpha_split: Some(250),
                ..*definition.params()
            });
        let background = definition
            .clone()
            .with_blend(BlendMode::Opaque)
            .with_depth(DepthMode::TestWrite);
        let mut farther = object.vertices().clone();
        for i in 0..farther.count() {
            farther.set_vertex_blob(i, |bytes| {
                bytes[8..12].copy_from_slice(&0.75f32.to_le_bytes())
            });
        }
        let mut make_object = |vertices, definition| {
            Rc::new(
                VulkanRenderObject::new(
                    vertices,
                    (0..6).collect(),
                    Rc::new(VulkanMaterial::new(
                        definition,
                        device,
                        allocator,
                        runner,
                        textures,
                        shaders,
                        descriptors,
                    )),
                    false,
                    allocator,
                    runner,
                    manager,
                    descriptors,
                )
                .unwrap(),
            )
        };
        let objects = [
            make_object(object.vertices().clone(), &split),
            make_object(farther, &background),
        ];
        let split_material = objects[0].material();
        let instance = PerInstanceUniformBuffer::_new(&Mat44::new_identity());
        let draws = objects.each_ref().map(|object| (object.clone(), instance));
        let ubo = PerFrameUniformBuffer::new(&Mat44::new_identity(), &projection);
        let ubos = [Buffer::new_dynamic_buffer_with_data(
            allocator,
            BufferType::Uniform,
            std::slice::from_ref(&ubo),
        )
        .unwrap()];
        let sets = descriptors
            .allocate_per_frame_descriptor_sets(&ubos)
            .unwrap();
        descriptors.write_shadow_map_binding(&sets, shadow_map.image_view(), shadow_map.sampler());
        let mut frame = DrawFrame::new(allocator, descriptors, manager);
        for (reference, repetitions) in [(249u8, 1), (250, 2), (251, 1)] {
            let a = f32::from(reference) / 255.0;
            split_material.update_params(MaterialParams {
                tint: [1., 1., 1., a],
                ..*split.params()
            });
            frame.prepare_visible_with_quads(&draws, &[], &[], &[]);
            let expected = (0..repetitions).fold(80.0, |dst: f32, _| {
                (a * a * 255.0 + dst * (1.0 - a)).round()
            }) as u8;
            for count in [1, 2] {
                let pixels = target.render_with(1., |device, cb, pipelines| {
                    SwapChain::bind_scene_set(device, pipelines, cb, sets[0], [&[], &[], &objects]);
                    SwapChain::draw_bucket(device, pipelines, cb, objects[..count].iter(), &frame);
                });
                let expected = if count == 2 && reference < 250 {
                    255
                } else {
                    expected
                };
                assert!(
                    pixels[3].abs_diff(expected) <= 1,
                    "alpha {reference}, {count} draws: {} != {expected}",
                    pixels[3]
                );
            }
        }
        descriptors.free_per_frame_descriptor_sets(&sets);
    }
    for (shadow_path, occluded, point_radius, tree_lod, tree_wind, beyond_range, projected) in [
        (false, false, None, false, false, false, None),
        (true, false, None, false, false, false, None),
        (true, true, None, false, false, false, None),
        (true, false, None, false, false, true, None),
        (false, false, Some(2.0), false, false, false, None),
        (true, true, Some(2.0), false, false, false, None),
        (false, false, Some(1.0), false, false, false, None),
        (false, false, None, true, false, false, None),
        (true, true, None, true, false, false, None),
        (false, false, None, false, true, false, None),
        // 4x4 active tiles: one lit texel at (2,1) in tile 0, one blocker at
        // (3,2) in tile 1. Only the wide filter picks up that blocker.
        (
            true,
            false,
            None,
            false,
            false,
            false,
            Some((0.3125, false, [0.1875, 0.1875])),
        ),
        (
            true,
            false,
            None,
            false,
            false,
            false,
            Some((1.1, false, [0.75, 0.75])),
        ),
        (
            true,
            false,
            None,
            false,
            false,
            false,
            Some((0.9, false, [0.9, 0.775])),
        ),
        (
            true,
            false,
            None,
            false,
            false,
            false,
            Some((0.3125, true, [0.59375, 0.59375])),
        ),
    ] {
        let authored_depth_probe = program == ShaderProgram::StaticVertexGloss
            && projected.is_some_and(|(u, _, _)| u > 1.0);
        if foliage && point_radius.is_some()
            || (tree_lod || tree_wind) && !foliage
            || beyond_range && skin_normal
            || projected.is_some() && !(terrain || skin || authored_depth_probe)
        {
            continue;
        }
        if foliage {
            use crate::components::billboard::TreeWind;
            let crown = Vec3::new(0., 0.75f32.sqrt(), -0.5);
            let instance =
                PerInstanceUniformBuffer::with_crown(&Mat44::new_identity(), crown, tree_lod)
                    .with_tree_wind(tree_wind.then_some(TreeWind {
                        root: Vec3::new(-0.01, -0.01, 0.),
                        anchor_extent: 0.01,
                        direction: Vec3::new(1., 0., 0.),
                    }));
            frame.prepare_visible_with_quads(&[(object.clone(), instance)], &[], &[], &[]);
        }
        let mut view = Mat44::new_identity();
        let mut proj = projection;
        if beyond_range {
            // Move camera depth beyond the last split, but preserve raster
            // coverage and valid light UVs over an occluded shadow map.
            view[2][3] = -31.0;
            proj[2][3] = 31.0;
        }
        let mut per_frame = PerFrameUniformBuffer::new(&view, &proj);
        let point = point_radius.map(|radius| ([0., 0., -0.5], [0.6, 0.3, 0.1], [0., radius]));
        let ambient = if terrain {
            0.5
        } else if skin_normal {
            0.8
        } else {
            0.2
        };
        per_frame.set_lighting([ambient; 3], point.as_slice());
        per_frame.set_sun(Some((
            [0., 0., -1.],
            if skin_normal { [0.; 3] } else { sun },
        )));
        if shadow_path {
            let mut light = Mat44::new_identity();
            if !occluded && !beyond_range {
                light[2][3] = 2.0; // Outside the shadow volumes.
            }
            let texel = 1.0 / shadow_map.extent().width as f32;
            per_frame.set_shadow(Some(([light; 3], [10., 20., 30.], [1., 0., texel, 1.])));
        }
        if let Some((u, fade, _)) = projected {
            let mut first = Mat44::new_identity();
            first[0][0] = 0.0;
            first[1][1] = 0.0;
            first[0][3] = 2.0 * u - 1.0;
            first[1][3] = -0.375;
            let mut second = first;
            second[0][3] = 0.0;
            let far = if fade { 0.0 } else { 2000.0 };
            per_frame.set_shadow(Some((
                [first, second, first],
                [far - 1.0, far, 2.0],
                [1., 0., 0.25, 1.],
            )));
            per_frame.use_projected_shadow_regions();
            runner
                .run_commands_one_shot(|dev, cb| unsafe {
                    for cascade in 0..super::super::shadow_map::CASCADE_COUNT {
                        let clear = [vk::ClearValue {
                            depth_stencil: vk::ClearDepthStencilValue {
                                depth: if cascade == 1 { 1.0 } else { 0.0 },
                                stencil: 0,
                            },
                        }];
                        let (_, scissor) = super::super::shadow_map::shadow_raster(4);
                        let begin = vk::RenderPassBeginInfo::default()
                            .render_pass(shadow_map.render_pass())
                            .framebuffer(shadow_map.framebuffer(cascade))
                            .render_area(scissor)
                            .clear_values(&clear);
                        dev.cmd_begin_render_pass(*cb, &begin, vk::SubpassContents::INLINE);
                        if cascade < 2 {
                            let (x, y, depth) = if cascade == 0 {
                                (2, 1, 1.0)
                            } else {
                                (3, 2, 0.0)
                            };
                            let rect = vk::ClearRect::default()
                                .rect(vk::Rect2D {
                                    offset: vk::Offset2D { x, y },
                                    extent: vk::Extent2D {
                                        width: 1,
                                        height: 1,
                                    },
                                })
                                .layer_count(1);
                            let lit = vk::ClearAttachment::default()
                                .aspect_mask(vk::ImageAspectFlags::DEPTH)
                                .clear_value(vk::ClearValue {
                                    depth_stencil: vk::ClearDepthStencilValue { depth, stencil: 0 },
                                });
                            dev.vk_device().cmd_clear_attachments(*cb, &[lit], &[rect]);
                        }
                        dev.cmd_end_render_pass(*cb);
                    }
                })
                .unwrap();
        }
        let mut ubos = [Buffer::new_dynamic_buffer_with_data(
            allocator,
            BufferType::Uniform,
            std::slice::from_ref(&per_frame),
        )
        .unwrap()];
        let sets = descriptors
            .allocate_per_frame_descriptor_sets(&ubos)
            .unwrap();
        descriptors.write_shadow_map_binding(&sets, shadow_map.image_view(), shadow_map.sampler());
        let draw = |target: &mut QuadReadback<'_>, frame: &DrawFrame| {
            target.render_with(1., |device, cb, pipelines| {
                let pipeline = pipelines.create_pipeline_if_not_exist(&material);
                device.cmd_bind_pipeline(
                    cb,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline.vk_pipeline(),
                );
                device.cmd_bind_vertex_buffers(cb, 0, &[frame.vertex_buffer(&object)], &[0]);
                device.cmd_bind_descriptor_sets(
                    cb,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline.pipeline_layout().vk_pipeline_layout(),
                    0,
                    &[
                        sets[0],
                        frame.descriptor_set(),
                        object.vk_descriptor_set(),
                        frame.material_descriptor_set(&material),
                    ],
                    &[frame.get_offset(object.dub_index()) as u32],
                );
                unsafe { device.vk_device().cmd_draw(cb, 6, 1, 0, 0) };
            })
        };
        if authored_depth_probe {
            let mut probe = |depth, gloss_lift, far| {
                let mut light = Mat44::new_identity();
                light[0][0] = 0.0;
                light[1][1] = 0.0;
                light[1][3] = -0.375;
                light[2][2] = 0.0;
                light[2][3] = depth;
                let mut outside = light;
                outside[0][3] = 1.2;
                per_frame.set_shadow(Some((
                    [outside, light, outside],
                    [0.9 * far, far, 2.],
                    [1., 0., 0.25, 1.],
                )));
                per_frame.use_projected_shadow_regions();
                per_frame.set_pal5_static_gloss_lift(gloss_lift);
                ubos[0].copy_memory_from(std::slice::from_ref(&per_frame));
                draw(target, &frame)
            };
            assert!(
                probe(1.0, None, 2000.) != probe(1.25, None, 2000.),
                "control must see the cleared atlas"
            );
            let lift = Some([0.05, 0.1, 0.15]);
            assert!(
                probe(1.0, lift, 2000.) == probe(1.25, lift, 2000.),
                "authored gloss must saturate projected depth at the far plane"
            );
            // Hold the view at depth 1100 with unchanged screen coverage and atlas taps.
            view[2][3] = -1100.5;
            proj[2][3] = 1100.5;
            let mut light = Mat44::new_identity();
            light[0][0] = 0.0;
            light[1][1] = 0.0;
            light[1][3] = -0.375;
            let mut fade_probe = |far, gloss_lift| {
                let mut ubo = PerFrameUniformBuffer::new(&view, &proj);
                ubo.set_lighting([ambient; 3], &[]);
                ubo.set_sun(Some(([0., 0., -1.], sun)));
                ubo.set_shadow(Some(([light; 3], [0.9 * far, far, 1.], [1., 0., 0.25, 1.])));
                ubo.use_projected_shadow_regions();
                ubo.set_pal5_static_gloss_lift(gloss_lift);
                ubos[0].copy_memory_from(std::slice::from_ref(&ubo));
                draw(target, &frame)
            };
            for (gloss_lift, fraction) in [(lift, 0.5), (None, 1.0 / 6.0)] {
                let shadowed = fade_probe(2000., gloss_lift);
                let fading = fade_probe(1200., gloss_lift);
                let lit = fade_probe(1000., gloss_lift);
                assert_ne!(shadowed, lit, "fade probe must sample a shadow");
                for ((&a, &b), &actual) in shadowed.iter().zip(&lit).zip(&fading) {
                    let expected =
                        (f32::from(a) * (1.0 - fraction) + f32::from(b) * fraction).round() as u8;
                    assert!(actual.abs_diff(expected) <= 1, "{actual} != {expected}");
                }
            }
            descriptors.free_per_frame_descriptor_sets(&sets);
            continue;
        }
        let pixels = draw(target, &frame);
        if skin && projected.is_none() && point_radius.is_none() && !beyond_range {
            let original = material.params();
            let override_rgb = [0.8, 0.5, 0.3];
            let ambient_mix: f32 = if occluded { 1.8 } else { 0.4 };
            let skin_ambient = override_rgb
                .map(|channel| channel * ambient_mix + ambient * (1.0 - ambient_mix).max(0.0));
            material.update_params(MaterialParams {
                pal5_skin_ambient: Some(override_rgb),
                ..original
            });
            let mut override_frame = DrawFrame::new(allocator, descriptors, manager);
            override_frame.prepare(std::slice::from_ref(&entity));
            per_frame.set_pal5_skin_ambient_mix(Some(ambient_mix));
            ubos[0].copy_memory_from(std::slice::from_ref(&per_frame));
            let overridden = draw(target, &override_frame);
            for (i, pixel) in overridden.chunks_exact(4).enumerate() {
                let t =
                    ((i % target.extent.width as usize) as f32 + 0.5) / target.extent.width as f32;
                for c in 0..3 {
                    let factor = if shadow_path {
                        let ndl = if occluded {
                            0.0
                        } else {
                            (1.0 - 2.0 * t).max(0.0)
                        };
                        (skin_ambient[c] + sun[c] * ndl).min(1.0) * tint[c]
                    } else {
                        let front = (skin_ambient[c] + 0.6 * sun[c]) * tint[c];
                        let back = skin_ambient[c] * tint[c];
                        front.min(1.0) * (1.0 - t) + back.min(1.0) * t
                    };
                    let expected = ([100., 60., 30.][c] * factor).round() as u8;
                    assert!(
                        pixel[c].abs_diff(expected) <= 1,
                        "harbor skin shadow={shadow_path} occluded={occluded} pixel={i} channel={c}: got {}, expected {expected}",
                        pixel[c]
                    );
                }
                assert_eq!(pixel[3], 255);
            }
            if !shadow_path {
                let mut mirror = PerFrameUniformBuffer::new(&view, &proj);
                mirror.set_lighting([ambient; 3], &[]);
                mirror.set_sun(Some(([0., 0., -1.], sun)));
                mirror.set_harbor_reflection_world_clip(-2.0);
                mirror.set_pal5_skin_ambient_mix(Some(ambient_mix));
                ubos[0].copy_memory_from(std::slice::from_ref(&mirror));
                assert_eq!(draw(target, &override_frame), overridden);
            }
            per_frame.set_pal5_skin_ambient_mix(None);
            ubos[0].copy_memory_from(std::slice::from_ref(&per_frame));
            material.update_params(original);
        }
        let authored_lift = [0.05, 0.1, 0.15];
        let authored = (program == ShaderProgram::StaticVertexGloss
            && shadow_path
            && !beyond_range
            && point_radius.is_none())
        .then(|| {
            per_frame.set_pal5_static_gloss_lift(Some(authored_lift));
            ubos[0].copy_memory_from(std::slice::from_ref(&per_frame));
            draw(target, &frame)
        });
        let reflected =
            (program == ShaderProgram::StaticVertexGloss && !shadow_path && point_radius.is_none())
                .then(|| {
                    per_frame.set_pal5_static_gloss_lift(Some(authored_lift));
                    ubos[0].copy_memory_from(std::slice::from_ref(&per_frame));
                    let main = draw(target, &frame);
                    per_frame.set_harbor_reflection_world_clip(-2.0);
                    ubos[0].copy_memory_from(std::slice::from_ref(&per_frame));
                    let reflected = draw(target, &frame);
                    assert!(
                        main == reflected,
                        "without an atlas, the main and mirrored harbor must use the same lighting"
                    );
                    reflected
                });
        if authored.is_some() || reflected.is_some() {
            per_frame.set_pal5_shadowed_world_fog(crate::scene::Fog::new(
                [0.2, 0.4, 0.6],
                -100.,
                -50.,
            ));
            ubos[0].copy_memory_from(std::slice::from_ref(&per_frame));
            let fogged = draw(target, &frame);
            if let Some(reflected) = &reflected {
                assert_eq!(&fogged, reflected, "unshadowed reflection must not fog");
            } else {
                assert_eq!(&fogged[..4], &[51, 102, 153, 255]);
            }
        }
        if terrain && projected.is_none() && point_radius.is_none() && !occluded && !beyond_range {
            let fog_rgb = [51, 102, 153];
            per_frame.set_pal5_shadowed_world_fog(crate::scene::Fog::new(
                fog_rgb.map(|channel| f32::from(channel) / 255.0),
                -1.0,
                0.0,
            ));
            ubos[0].copy_memory_from(std::slice::from_ref(&per_frame));
            let fogged = draw(target, &frame);
            for (before, after) in pixels.chunks_exact(4).zip(fogged.chunks_exact(4)) {
                for (i, &color) in fog_rgb.iter().enumerate() {
                    let expected = if shadow_path {
                        before[i].midpoint(color)
                    } else {
                        before[i]
                    };
                    assert!(
                        after[i].abs_diff(expected) <= 1,
                        "terrain local fog: shadow={shadow_path} channel={i} actual={} expected={expected}",
                        after[i],
                    );
                }
                assert_eq!(after[3], 255);
            }
        }
        if tree_wind {
            let bottom_left =
                (target.extent.height as usize - 1) * target.extent.width as usize * 4;
            assert_eq!(
                &pixels[..4],
                &[20, 40, 60, 80],
                "tip moved off the left edge"
            );
            assert_eq!(
                pixels[bottom_left + 3],
                255,
                "root still covers the left edge"
            );
            descriptors.free_per_frame_descriptor_sets(&sets);
            continue;
        }
        for (i, pixel) in pixels.chunks_exact(4).enumerate() {
            let t = ((i % target.extent.width as usize) as f32 + 0.5) / target.extent.width as f32;
            let spec = if beyond_range {
                0.0
            } else {
                (0.5f32 / 0.2502f32.sqrt()).powi(32) * (1.0 - t) * 0.5
            };
            for c in 0..3 {
                let baked = [64., 128., 255.][c] / 255.0;
                let albedo = (terrain_base[c] * 128. + terrain_overlay[c] * 127.) / 255.;
                let point_rgb = point_radius.map_or(0.0, |radius| {
                    let distance = 1.0002f32.sqrt();
                    // Only the left vertices face the light. The rasterizer
                    // interpolates their response over the entire quad.
                    [0.6, 0.3, 0.1][c] * (1.0 / distance - 1.0 / radius).max(0.0) * (1.0 - t)
                });
                let (lit, gloss) = if shadow_path {
                    let ndl = (1.0 - 2.0 * t).max(0.0);
                    let visibility = projected.map_or(if occluded { 0.0 } else { 1.0 }, |p| p.2[0]);
                    let direct =
                        visibility * (ambient * 0.35 * (ndl * 5.0).min(1.0) + sun[c] * 0.6 * ndl);
                    let lit = (ambient * 0.65 + direct) * (baked * (1.0 - t) + t);
                    (lit, spec)
                } else {
                    let lit = (ambient + 0.6 * sun[c]) * baked * (1.0 - t) + ambient * t;
                    (lit, spec * sun[c])
                };
                let expected = if terrain {
                    albedo * (1.0 + gloss * 128.0 / 255.0) * (lit + point_rgb)
                } else if foliage {
                    let exposure = if tree_lod {
                        0.5
                    } else {
                        0.25 + 0.5 * (1.0 - t)
                    };
                    [100., 60., 30.][c] * (0.2 * tint[c] + 0.6 * sun[c] * exposure)
                } else if skin {
                    let light = if shadow_path {
                        let ndl = (1.0 - 2.0 * t).max(0.0);
                        let visibility =
                            projected.map_or(if occluded { 0.0 } else { 1.0 }, |p| p.2[1]);
                        let direct =
                            visibility * (0.076 * (ndl * 4.0).min(1.0) + sun[c] * 0.6 * ndl);
                        (0.124 + direct + point_rgb).min(1.0)
                    } else {
                        0.2 + 0.6 * sun[c] * (1.0 - t) + point_rgb
                    };
                    [100., 60., 30.][c] * light * tint[c]
                } else if skin_normal {
                    let light = if shadow_path {
                        0.8 * 0.62 * tint[c] + point_rgb
                    } else {
                        (0.8 + point_rgb).min(1.0) * tint[c]
                    };
                    [100., 60., 30.][c] * light
                } else {
                    let spec = spec * 0.6 * sun[c];
                    let factor = if shadow_path {
                        let ndl = (1.0 - 2.0 * t).max(0.0);
                        let direct = if occluded {
                            0.0
                        } else {
                            0.076 * (ndl * 4.0).min(1.0) + sun[c] * 0.6 * ndl
                        };
                        (0.124 + direct + point_rgb) * tint[c] * (1.0 + spec)
                    } else {
                        (0.2 + 0.6 * sun[c] * (1.0 - t)) * tint[c] + point_rgb + spec
                    };
                    [100., 60., 30.][c] * factor
                }
                .round() as u8;
                assert!(
                    pixel[c].abs_diff(expected) <= 1,
                    "{program:?} shadow={shadow_path} occluded={occluded} point_radius={point_radius:?} pixel={i} channel={c}: got {}, expected {expected}",
                    pixel[c]
                );
                if let Some(authored) = &authored {
                    let ndl = (1.0 - 2.0 * t).max(0.0);
                    let extra = if occluded {
                        0.0
                    } else {
                        sun[c] * ndl + authored_lift[c] * (5.0 * ndl).min(1.0)
                    };
                    let front = ambient + authored_lift[c] + sun[c];
                    let gloss = ((front - 1.0).max(0.0) * 0.5 * (1.0 - t) + spec) * sun[c];
                    let expected =
                        ([100., 60., 30.][c] * (ambient + extra) * tint[c] * (1.0 + gloss)).round()
                            as u8;
                    assert!(
                        authored[i * 4 + c].abs_diff(expected) <= 1,
                        "authored gloss occluded={occluded} pixel={i} channel={c}: got {}, expected {expected}",
                        authored[i * 4 + c]
                    );
                }
                if let Some(reflected) = &reflected {
                    let raw_ambient = ambient + authored_lift[c];
                    let front = raw_ambient + sun[c];
                    let diffuse =
                        (front * tint[c]).min(1.0) * (1.0 - t) + raw_ambient * tint[c] * t;
                    let gloss = ((front - 1.0).max(0.0) * 0.5 * (1.0 - t) + spec) * sun[c];
                    let expected = ([100., 60., 30.][c] * (diffuse + gloss)).round() as u8;
                    assert!(
                        reflected[i * 4 + c].abs_diff(expected) <= 1,
                        "reflected gloss pixel={i} channel={c}: got {}, expected {expected}",
                        reflected[i * 4 + c]
                    );
                }
            }
            assert_eq!(pixel[3], 255);
        }
        if !shadow_path && point_radius.is_none() {
            per_frame.set_pal5_static_gloss_lift(None);
            per_frame.set_harbor_reflection_world_clip(0.0);
            ubos[0].copy_memory_from(std::slice::from_ref(&per_frame));
            let clipped = draw(target, &frame);
            let bottom = (target.extent.height as usize - 1) * target.extent.width as usize * 4;
            assert_ne!(&pixels[bottom..bottom + 4], &[20, 40, 60, 80]);
            assert_eq!(&clipped[bottom..bottom + 4], &[20, 40, 60, 80]);
            assert_eq!(&clipped[..4], &pixels[..4]);
        }
        descriptors.free_per_frame_descriptor_sets(&sets);
    }
}

fn check_title_lighting(
    device: &Rc<Device>,
    allocator: &Rc<vk_mem::Allocator>,
    runner: &Rc<AdhocCommandRunner>,
    descriptors: &Rc<DescriptorManager>,
    manager: &Arc<DynamicUniformBufferManager>,
    shaders: &VulkanShaderCache,
    textures: &mut VulkanTextureStore,
    target: &mut QuadReadback<'_>,
    shadow_map: &super::super::shadow_map::ShadowMap,
) {
    use crate::{comdef::IEntityExt, math::Mat44, rendering::MaterialParams, scene::CoreEntity};
    let albedo = TextureStore::get_or_update("test::title-lighting-albedo", || {
        Some(image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([200, 120, 40, 255]),
        ))
    });
    let normal_map = TextureStore::get_or_update("test::title-lighting-normal", || {
        Some(image::RgbaImage::from_pixel(
            1,
            1,
            image::Rgba([128, 0, 255, 255]),
        ))
    });
    for (case, program, normal_z, fog) in [
        (0, ShaderProgram::StaticVertexGloss, 1., false),
        (1, ShaderProgram::Pal5PrelitGloss, 1., false),
        (2, ShaderProgram::StaticVertexGloss, -1., false),
        (3, ShaderProgram::Pal5RigidNormalLit, 1., false),
        (4, ShaderProgram::Pal5NormalLit, 1., false),
        (5, ShaderProgram::StaticVertexGloss, 1., true),
        (6, ShaderProgram::Pal5PrelitGloss, 1., false),
        (7, ShaderProgram::Pal5SkinLit, 1., false),
    ] {
        let mapped = matches!(
            program,
            ShaderProgram::Pal5RigidNormalLit | ShaderProgram::Pal5NormalLit
        );
        let mut projection = Mat44::new_identity();
        projection[0][0] = 10.;
        projection[1][1] = 10.;
        let mut per_frame = PerFrameUniformBuffer::new(&Mat44::new_identity(), &projection);
        per_frame.set_lighting([0.1, 0.2, 0.3], &[]);
        per_frame.set_pal5_unshadowed(Some(crate::scene::Pal5UnshadowedLighting {
            gloss_specular: 0.5,
            skin_ambient_scale: 0.8,
        }));
        per_frame.set_sun(Some((
            if mapped { [0.6, 0., 0.8] } else { [0., 0., 1.] },
            [0.4, 0.2, 0.1],
        )));
        per_frame.set_fog(fog.then_some(([0.2, 0.3, 0.4], 0., 1.)));
        let mut ubos = [Buffer::new_dynamic_buffer_with_data(
            allocator,
            BufferType::Uniform,
            std::slice::from_ref(&per_frame),
        )
        .unwrap()];
        let frame_sets = descriptors
            .allocate_per_frame_descriptor_sets(&ubos)
            .unwrap();
        let definition = MaterialDef::builder(program)
            .textures(if mapped {
                vec![albedo.clone(), normal_map.clone()]
            } else {
                vec![albedo.clone()]
            })
            .blend(BlendMode::Opaque)
            .cull(CullMode::None)
            .params(MaterialParams {
                ambient: if program == ShaderProgram::Pal5RigidNormalLit {
                    [0.3, 32., 0.15, 32.]
                } else if mapped {
                    [1., 1., 0.3, 32.]
                } else {
                    MaterialParams::default().ambient
                },
                alpha_ref: if case == 6 { 49.5 / 255. } else { 0. },
                ..Default::default()
            })
            .build();
        let material = Rc::new(VulkanMaterial::new(
            &definition,
            device,
            allocator,
            runner,
            textures,
            shaders,
            descriptors,
        ));
        let mut bytes = vec![];
        for (x, y) in [
            (-0.1f32, -0.1f32),
            (0.1, -0.1),
            (-0.1, 0.1),
            (-0.1, 0.1),
            (0.1, -0.1),
            (0.1, 0.1),
        ] {
            for value in [x, y, -0.5] {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            if program == ShaderProgram::Pal5PrelitGloss {
                let argb = if case == 6 {
                    0x3180_4060u32
                } else {
                    0x8080_4060u32
                };
                bytes.extend_from_slice(&argb.to_le_bytes());
            }
            let mut vertex = vec![0.0f32, 0., normal_z];
            if mapped {
                vertex.extend_from_slice(&[1., 0., 0.]);
            }
            vertex.extend_from_slice(&[0.5, 0.5]);
            for value in vertex {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        let mut components =
            VertexComponents::POSITION | VertexComponents::NORMAL | VertexComponents::TEXCOORD;
        if mapped {
            components |= VertexComponents::TANGENT;
        }
        if program == ShaderProgram::Pal5PrelitGloss {
            components |= VertexComponents::DIFFUSE_ARGB;
        }
        let object = Rc::new(
            VulkanRenderObject::new(
                VertexBuffer::new_with_data_blob(components, bytes),
                (0..6).collect(),
                material.clone(),
                false,
                allocator,
                runner,
                manager,
                descriptors,
            )
            .unwrap(),
        );
        let entity = CoreEntity::create("title lighting GPU".into(), true);
        let mut component = RenderingComponent::new();
        component.push_render_object(RenderObjectHandle::from_vulkan(object.clone()));
        entity.set_rendering_component(Some(Rc::new(component)));
        let mut frame = DrawFrame::new(allocator, descriptors, manager);
        frame.prepare(std::slice::from_ref(&entity));
        let draw = |target: &mut QuadReadback<'_>| {
            target.render_with(1., |device, cb, pipelines| {
                let pipeline = pipelines.create_pipeline_if_not_exist(&material);
                device.cmd_bind_pipeline(
                    cb,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline.vk_pipeline(),
                );
                device.cmd_bind_vertex_buffers(cb, 0, &[frame.vertex_buffer(&object)], &[0]);
                device.cmd_bind_descriptor_sets(
                    cb,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline.pipeline_layout().vk_pipeline_layout(),
                    0,
                    &[
                        frame_sets[0],
                        frame.descriptor_set(),
                        object.vk_descriptor_set(),
                        frame.material_descriptor_set(&material),
                    ],
                    &[frame.get_offset(object.dub_index()) as u32],
                );
                unsafe { device.vk_device().cmd_draw(cb, 6, 1, 0, 0) };
            })
        };
        let pixels = draw(target);
        if case == 6 {
            assert!(
                pixels
                    .chunks_exact(4)
                    .all(|pixel| pixel == [20, 40, 60, 80])
            );
            descriptors.free_per_frame_descriptor_sets(&frame_sets);
            continue;
        }
        if program == ShaderProgram::Pal5NormalLit {
            per_frame.set_harbor_reflection_world_clip(0.0);
            ubos[0].copy_memory_from(std::slice::from_ref(&per_frame));
            let clipped = draw(target);
            let bottom = (target.extent.height as usize - 1) * target.extent.width as usize * 4;
            assert_ne!(&pixels[bottom..bottom + 4], &[20, 40, 60, 80]);
            assert_eq!(&clipped[bottom..bottom + 4], &[20, 40, 60, 80]);
            assert_eq!(&clipped[..4], &pixels[..4]);
        }
        let highlight = (0.5f64 / 0.27f64.sqrt()).powi(32);
        if case == 1 {
            let mut projected = Mat44::new_identity();
            projected[2][2] = 0.0;
            projected[2][3] = 0.5;
            per_frame.set_shadow(Some((
                [projected; 3],
                [1800., 2000., 1.],
                [1., 0., 0.25, 1.],
            )));
            per_frame.use_projected_shadow_regions();
            ubos[0].copy_memory_from(std::slice::from_ref(&per_frame));
            descriptors.write_shadow_map_binding(
                &frame_sets,
                shadow_map.image_view(),
                shadow_map.sampler(),
            );
            for (clear_depth, lighting) in [(0., [0.1, 0.2, 0.3]), (1., [0.5, 0.4, 0.4])] {
                runner
                    .run_commands_one_shot(|dev, cb| {
                        let (_, scissor) = super::super::shadow_map::shadow_raster(4);
                        let clear = [vk::ClearValue {
                            depth_stencil: vk::ClearDepthStencilValue {
                                depth: clear_depth,
                                stencil: 0,
                            },
                        }];
                        for region in 0..super::super::shadow_map::CASCADE_COUNT {
                            let begin = vk::RenderPassBeginInfo::default()
                                .render_pass(shadow_map.render_pass())
                                .framebuffer(shadow_map.framebuffer(region))
                                .render_area(scissor)
                                .clear_values(&clear);
                            dev.cmd_begin_render_pass(*cb, &begin, vk::SubpassContents::INLINE);
                            dev.cmd_end_render_pass(*cb);
                        }
                    })
                    .unwrap();
                let expected = std::array::from_fn::<_, 3, _>(|i| {
                    [200., 120., 40.][i]
                        * ([128., 64., 96.][i] / 255.)
                        * (1.0 + [0.2, 0.1, 0.05][i] * highlight)
                        * lighting[i]
                        * 128.
                        / 255.
                });
                for pixel in draw(target).chunks_exact(4) {
                    for i in 0..3 {
                        assert!(
                            (f64::from(pixel[i]) - expected[i]).abs() < 2.,
                            "shadow depth {clear_depth}: {pixel:?} != {expected:?}"
                        );
                    }
                    assert_eq!(pixel[3], 128);
                }
            }
        }
        let expected = match case {
            1 => std::array::from_fn(|i| {
                [200., 120., 40.][i]
                    * ([128., 64., 96.][i] / 255. + [0.2, 0.1, 0.05][i] * highlight)
                    * 128.
                    / 255.
            }),
            2 => [20., 24., 12.],
            3 => [99.2, 47.76, 15.96],
            4 => [47.23, 32.17, 13.36],
            7 => [96., 43.2, 13.6],
            _ => [
                200. * (0.5 + 0.2 * highlight),
                120. * (0.4 + 0.1 * highlight),
                40. * (0.4 + 0.05 * highlight),
            ],
        };
        let expected = std::array::from_fn::<_, 3, _>(|i| {
            if fog {
                (expected[i] + [0.2, 0.3, 0.4][i] * 255.) * 0.5
            } else {
                expected[i]
            }
        });
        for pixel in pixels.chunks_exact(4) {
            for i in 0..3 {
                assert!(
                    (f64::from(pixel[i]) - expected[i]).abs() < 2.,
                    "case {case}: {pixel:?} != {expected:?}"
                );
            }
            assert_eq!(pixel[3], if case == 1 { 128 } else { 255 });
        }
        if program == ShaderProgram::Pal5RigidNormalLit {
            let original = material.params();
            let override_rgb = [0.6f32, 0.4, 0.2];
            material.update_params(MaterialParams {
                pal5_skin_ambient: Some(override_rgb),
                ..original
            });
            let mut override_frame = DrawFrame::new(allocator, descriptors, manager);
            override_frame.prepare(std::slice::from_ref(&entity));
            let draw_override = |target: &mut QuadReadback<'_>| {
                target.render_with(1., |device, cb, pipelines| {
                    let pipeline = pipelines.create_pipeline_if_not_exist(&material);
                    device.cmd_bind_pipeline(
                        cb,
                        vk::PipelineBindPoint::GRAPHICS,
                        pipeline.vk_pipeline(),
                    );
                    device.cmd_bind_vertex_buffers(
                        cb,
                        0,
                        &[override_frame.vertex_buffer(&object)],
                        &[0],
                    );
                    device.cmd_bind_descriptor_sets(
                        cb,
                        vk::PipelineBindPoint::GRAPHICS,
                        pipeline.pipeline_layout().vk_pipeline_layout(),
                        0,
                        &[
                            frame_sets[0],
                            override_frame.descriptor_set(),
                            object.vk_descriptor_set(),
                            override_frame.material_descriptor_set(&material),
                        ],
                        &[override_frame.get_offset(object.dub_index()) as u32],
                    );
                    unsafe { device.vk_device().cmd_draw(cb, 6, 1, 0, 0) };
                })
            };
            // mix = 0.0 (map.EnablePreLight(false)) must match the unoverridden draw.
            per_frame.set_pal5_skin_ambient_mix(Some(0.0));
            ubos[0].copy_memory_from(std::slice::from_ref(&per_frame));
            assert_eq!(draw_override(target), pixels);

            // Unshadowed mix = 0.5 blends baseAmbient with override_rgb while keeping
            // specular in mat.reflectance intact.
            per_frame.set_pal5_skin_ambient_mix(Some(0.5));
            ubos[0].copy_memory_from(std::slice::from_ref(&per_frame));
            let unshadowed = draw_override(target);
            let delta = [0.6 - 0.1, 0.4 - 0.2, 0.2 - 0.3];
            let albedo_rgb = [200.0, 120.0, 40.0];
            for pixel in unshadowed.chunks_exact(4) {
                for i in 0..3 {
                    let want = expected[i] + 0.5 * delta[i] * albedo_rgb[i];
                    assert!(
                        (f64::from(pixel[i]) - want).abs() < 2.,
                        "rigid bump unshadowed M-tag: {pixel:?} channel {i} != {want}"
                    );
                }
            }

            // Shadowed occluded draw uses 0.62 * blended baseAmbient (matching retail cb1
            // where the 'M'-tag blend runs before the 0.62/0.38 shadow split).
            let mut projected = Mat44::new_identity();
            projected[2][2] = 0.0;
            projected[2][3] = 0.5;
            per_frame.set_shadow(Some((
                [projected; 3],
                [1800., 2000., 1.],
                [1., 0., 0.25, 1.],
            )));
            per_frame.use_projected_shadow_regions();
            per_frame.set_pal5_skin_ambient_mix(Some(1.5));
            ubos[0].copy_memory_from(std::slice::from_ref(&per_frame));
            descriptors.write_shadow_map_binding(
                &frame_sets,
                shadow_map.image_view(),
                shadow_map.sampler(),
            );
            runner
                .run_commands_one_shot(|dev, cb| {
                    let (_, scissor) = super::super::shadow_map::shadow_raster(4);
                    let clear = [vk::ClearValue {
                        depth_stencil: vk::ClearDepthStencilValue {
                            depth: 0.0,
                            stencil: 0,
                        },
                    }];
                    for region in 0..super::super::shadow_map::CASCADE_COUNT {
                        let begin = vk::RenderPassBeginInfo::default()
                            .render_pass(shadow_map.render_pass())
                            .framebuffer(shadow_map.framebuffer(region))
                            .render_area(scissor)
                            .clear_values(&clear);
                        dev.cmd_begin_render_pass(*cb, &begin, vk::SubpassContents::INLINE);
                        dev.cmd_end_render_pass(*cb);
                    }
                })
                .unwrap();
            let shadowed_occluded = draw_override(target);
            for pixel in shadowed_occluded.chunks_exact(4) {
                for i in 0..3 {
                    // mix = 1.5 -> max(1.0 - 1.5, 0.0) = 0.0 -> baseAmbient = 1.5 * override_rgb
                    let want = (1.5 * f64::from(override_rgb[i]) * 0.62) * albedo_rgb[i];
                    assert!(
                        (f64::from(pixel[i]) - want).abs() < 2.,
                        "rigid bump shadowed M-tag: {pixel:?} channel {i} != {want}"
                    );
                }
            }
            per_frame.set_shadow(None);
            per_frame.set_pal5_skin_ambient_mix(None);
            ubos[0].copy_memory_from(std::slice::from_ref(&per_frame));
            material.update_params(original);
        }
        descriptors.free_per_frame_descriptor_sets(&frame_sets);
    }
}

fn check_actor_sampling(
    device: &Rc<Device>,
    allocator: &Rc<vk_mem::Allocator>,
    runner: &Rc<AdhocCommandRunner>,
    descriptors: &Rc<DescriptorManager>,
    manager: &Arc<DynamicUniformBufferManager>,
    shaders: &VulkanShaderCache,
    textures: &mut VulkanTextureStore,
    target: &mut QuadReadback<'_>,
) {
    use crate::{
        comdef::IEntityExt,
        math::{Mat44, Vec3},
        rendering::Pal3ActorMaterialDef,
        scene::{CoreEntity, Pal3Fog, SceneLightShading},
    };
    use std::io::Cursor;

    let name = "test::pal3-actor-straight-filtering";
    let image = image::RgbaImage::from_raw(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 0]).unwrap();
    let _premultiplied = TextureStore::get_or_update(name, || Some(image.clone()));
    let mut encoded = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut encoded, image::ImageFormat::Png)
        .unwrap();
    let definition = Pal3ActorMaterialDef::create_with_sampler(
        name,
        |_| Some(Cursor::new(encoded.into_inner())),
        SamplerDef {
            mipmap_mode: MipmapMode::Disabled,
            anisotropy: false,
            ..SamplerDef::DEFAULT
        },
    )
    .with_cull(CullMode::None);
    let mut params = *definition.params();
    params.ambient = [0.5, 0.25, 0.5, 1.];
    params.emissive = [0.1, 0.2, 0.3, 0.];
    params.pal3_actor_diffuse = [0.5, 0.8, 1., 1.];
    params.pal3_light_sample = Some([0., 0., 100.]);
    let shaded_definition = definition.clone().with_params(params);
    let material = Rc::new(VulkanMaterial::new(
        &definition,
        device,
        allocator,
        runner,
        textures,
        shaders,
        descriptors,
    ));
    let mut per_frame = PerFrameUniformBuffer::new(&Mat44::new_identity(), &Mat44::new_identity());
    per_frame.set_lighting([1.; 3], &[]);
    let ubo =
        Buffer::new_dynamic_buffer_with_data(allocator, BufferType::Uniform, &[per_frame]).unwrap();
    let mut unlit_scene =
        PerFrameUniformBuffer::new(&Mat44::new_identity(), &Mat44::new_identity());
    unlit_scene.set_lighting([0.1, 0.2, 0.3], &[]);
    unlit_scene.set_pal3_emissive_factor(0.5);
    let dark_ubo =
        Buffer::new_dynamic_buffer_with_data(allocator, BufferType::Uniform, &[unlit_scene])
            .unwrap();
    let mut fog_scene = PerFrameUniformBuffer::new(&Mat44::new_identity(), &Mat44::new_identity());
    fog_scene.set_lighting([1.; 3], &[]);
    fog_scene.set_pal3_fog(Some(Pal3Fog::Height {
        color: [0., 1., 0.],
        plane_offset: 101.,
        affects_vertex_color: false,
    }));
    let fog_ubo =
        Buffer::new_dynamic_buffer_with_data(allocator, BufferType::Uniform, &[fog_scene]).unwrap();
    let ubos = [ubo, dark_ubo, fog_ubo];
    let frame_sets = descriptors
        .allocate_per_frame_descriptor_sets(&ubos)
        .unwrap();
    let mut scene_lights = vec![
        SceneLightShading {
            position: Vec3::new(0., 0., -10000.),
            diffuse: [0.01; 3],
            ambient: [0.; 3],
            attenuation: [1., 0., 0.],
            affects_pal3_lightmap: false,
        };
        16
    ];
    scene_lights.push(SceneLightShading {
        position: Vec3::new(0., 0., 10000.),
        diffuse: [0.3, 0., 0.],
        ambient: [0.6, 0., 0.],
        attenuation: [2., 0., 0.],
        affects_pal3_lightmap: false,
    });
    let sample_lights = [
        SceneLightShading {
            position: Vec3::new(0., 0., -1.),
            diffuse: [0.8, 0., 0.],
            ambient: [0.4, 0., 0.],
            attenuation: [1., 1., 0.],
            affects_pal3_lightmap: false,
        },
        SceneLightShading {
            position: Vec3::new(0., 0., -2.),
            diffuse: [0.8, 0., 0.],
            ambient: [0.4, 0., 0.],
            attenuation: [1., 1., 0.],
            affects_pal3_lightmap: false,
        },
        SceneLightShading {
            position: Vec3::new(0., 0., 100.),
            ..scene_lights[16]
        },
    ];
    for (u, alpha, native_light_count, fog, expected) in [
        (0.25f32, None, None, false, [255, 0, 0, 255]),
        (0.5, None, None, false, [74, 20, 94, 168]),
        (0.75, None, None, false, [20, 40, 60, 80]),
        (0.5, Some(0.5), None, false, [47, 30, 77, 124]),
        (0.25, None, Some(0), false, [26, 0, 0, 255]),
        (0.25, None, Some(1), false, [121, 0, 0, 255]),
        (0.25, None, Some(2), false, [147, 0, 0, 255]),
        (0.25, None, Some(3), false, [198, 0, 0, 255]),
        (0.5, None, None, true, [10, 148, 30, 168]),
    ] {
        let authored = native_light_count.is_some();
        let material = if authored {
            Rc::new(VulkanMaterial::new(
                &shaded_definition,
                device,
                allocator,
                runner,
                textures,
                shaders,
                descriptors,
            ))
        } else {
            material.clone()
        };
        let mut bytes = vec![];
        for (x, y) in [
            (-1., -1.),
            (1., -1.),
            (-1., 1.),
            (-1., 1.),
            (1., -1.),
            (1., 1.),
        ] {
            for value in [x, y, 0f32, 0., 0., 1., u, 0.5] {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        let object = Rc::new(
            VulkanRenderObject::new(
                VertexBuffer::new_with_data_blob(
                    VertexComponents::POSITION
                        | VertexComponents::NORMAL
                        | VertexComponents::TEXCOORD,
                    bytes,
                ),
                (0..6).collect(),
                material.clone(),
                false,
                allocator,
                runner,
                manager,
                descriptors,
            )
            .unwrap(),
        );
        assert!(object.set_alpha_override(alpha));
        let entity = CoreEntity::create("actor sampling GPU".into(), true);
        let mut component = RenderingComponent::new();
        component.push_render_object(RenderObjectHandle::from_vulkan(object.clone()));
        entity.set_rendering_component(Some(Rc::new(component)));
        let mut frame = DrawFrame::new(allocator, descriptors, manager);
        if let Some(count) = native_light_count {
            let lights = match count {
                0 => &[],
                1 => &scene_lights[16..],
                2 => &scene_lights[..],
                _ => &sample_lights[..],
            };
            frame.prepare_visible_with_quads(
                &[(
                    object.clone(),
                    PerInstanceUniformBuffer::_new(&Mat44::new_identity()),
                )],
                &[],
                &[],
                lights,
            );
        } else {
            frame.prepare(&[entity]);
        }
        let material = object.material_rc().clone();
        let pixels = target.render_with(1., |device, cb, pipelines| {
            let pipeline = pipelines.create_pipeline_if_not_exist(&material);
            device.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, pipeline.vk_pipeline());
            device.cmd_bind_vertex_buffers(cb, 0, &[frame.vertex_buffer(&object)], &[0]);
            device.cmd_bind_descriptor_sets(
                cb,
                vk::PipelineBindPoint::GRAPHICS,
                pipeline.pipeline_layout().vk_pipeline_layout(),
                0,
                &[
                    frame_sets[if fog { 2 } else { usize::from(authored) }],
                    frame.descriptor_set(),
                    object.vk_descriptor_set(),
                    frame.material_descriptor_set(&material),
                ],
                &[frame.get_offset(object.dub_index()) as u32],
            );
            unsafe {
                device.vk_device().cmd_draw(cb, 6, 1, 0, 0);
            }
        });
        for pixel in pixels.chunks_exact(4) {
            assert!(
                pixel
                    .iter()
                    .zip(expected)
                    .all(|(&actual, expected)| actual.abs_diff(expected) <= 1),
                "u={u} alpha={alpha:?} lights={native_light_count:?} actual={pixel:?} expected={expected:?}"
            );
        }
    }
    descriptors.free_per_frame_descriptor_sets(&frame_sets);
}

fn check_actor_alpha(
    device: &Rc<Device>,
    allocator: &Rc<vk_mem::Allocator>,
    runner: &Rc<AdhocCommandRunner>,
    descriptors: &Rc<DescriptorManager>,
    manager: &Arc<DynamicUniformBufferManager>,
    shaders: &VulkanShaderCache,
    textures: &mut VulkanTextureStore,
    target: &mut QuadReadback<'_>,
    dynamic: bool,
    blend: BlendMode,
    program: ShaderProgram,
) {
    use crate::{
        comdef::IEntityExt,
        math::{Mat44, Vec3},
        scene::CoreEntity,
    };
    let color_override = program != ShaderProgram::Pal3Actor;
    let rejected = color_override && blend == BlendMode::AlphaTest;
    let texture_alpha = if rejected {
        64
    } else if color_override && blend == BlendMode::AlphaBlend {
        128
    } else {
        255
    };
    let texture = TextureStore::get_or_update(
        &format!("test::model-alpha-{color_override}-{texture_alpha}"),
        || {
            Some(image::RgbaImage::from_pixel(
                1,
                1,
                image::Rgba([255, 255, 255, texture_alpha]),
            ))
        },
    );
    let authored_tint = if color_override {
        [0.2, 0.4, 0.6, 1.]
    } else {
        [1.; 4]
    };
    let mut params = crate::rendering::MaterialParams::default();
    params.tint = authored_tint;
    params.intensity = 0.;
    params.ambient_floor = 1.;
    params.alpha_ref = if blend == BlendMode::AlphaTest {
        0.5
    } else {
        0.
    };
    let bound_textures = if program == ShaderProgram::TexturedLightmap {
        vec![texture.clone(), texture]
    } else {
        vec![texture]
    };
    let material = Rc::new(VulkanMaterial::new(
        &MaterialDef::builder(program)
            .textures(bound_textures)
            .blend(blend)
            .params(params)
            .cull(CullMode::None)
            .build(),
        device,
        allocator,
        runner,
        textures,
        shaders,
        descriptors,
    ));
    let make_object = |left: f32| {
        let mut bytes = vec![];
        for (x, y) in [
            (0., -1.),
            (1., -1.),
            (0., 1.),
            (0., 1.),
            (1., -1.),
            (1., 1.),
        ] {
            let mut values = vec![left + x, y, 0f32];
            if program == ShaderProgram::Pal3Actor {
                values.extend_from_slice(&[0., 0., 1.]);
            }
            values.extend_from_slice(&[0.5, 0.5]);
            if program == ShaderProgram::TexturedLightmap {
                values.extend_from_slice(&[0.5, 0.5]);
            }
            for value in values {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        let components = VertexComponents::POSITION
            | VertexComponents::TEXCOORD
            | match program {
                ShaderProgram::Pal3Actor => VertexComponents::NORMAL,
                ShaderProgram::TexturedLightmap => VertexComponents::TEXCOORD2,
                _ => VertexComponents::empty(),
            };
        Rc::new(
            VulkanRenderObject::new(
                VertexBuffer::new_with_data_blob(components, bytes),
                (0..6).collect(),
                material.clone(),
                dynamic,
                allocator,
                runner,
                manager,
                descriptors,
            )
            .unwrap(),
        )
    };
    let fading = make_object(-1.);
    let sibling = make_object(0.);
    let entity = CoreEntity::create("alpha GPU".into(), true);
    let mut component = RenderingComponent::new();
    component.push_render_object(RenderObjectHandle::from_vulkan(fading.clone()));
    component.push_render_object(RenderObjectHandle::from_vulkan(sibling.clone()));
    if color_override && blend == BlendMode::AlphaTest {
        component.set_transparent_order(0, (0, 0));
    }
    entity.set_rendering_component(Some(Rc::new(component)));
    if color_override && blend == BlendMode::AlphaTest {
        use crate::{
            math::Transform,
            scene::{BspVisibility, Camera, CoreScene},
        };

        let mut camera = Camera::new();
        camera.set_orthographic(2.0);
        camera.set_clip_planes(0.1, 10.0);
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., -2.));
        entity.update_world_transform(&Transform::new());
        let mut scratch = super::super::culling::FrameScratch::new();
        let full_scope = crate::scene::WaterReflectionScope::Full;
        scratch.bucketize_visible(
            &[entity.clone()],
            &camera,
            true,
            None,
            None,
            1.0,
            full_scope,
        );
        assert_eq!(scratch.cutout.len(), 1);
        assert!(Rc::ptr_eq(&scratch.cutout[0], &sibling));
        assert_eq!(scratch.transparent_ordered.len(), 1);
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[0], &fading));
        let component = entity.get_rendering_component().unwrap();
        let sphere = crate::math::BoundingSphere {
            center: [4., 0., 0.],
            radius: 1.,
        };
        component.set_deferred_atomic((0, 0), sphere);
        scratch.bucketize_visible(
            &[entity.clone()],
            &camera,
            true,
            None,
            None,
            1.0,
            full_scope,
        );
        assert!(scratch.cutout.is_empty());
        assert!(scratch.transparent_ordered.is_empty());

        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(-4., 0., -2.));
        entity.update_world_transform(&Transform::new());
        scratch.bucketize_visible(
            &[entity.clone()],
            &camera,
            true,
            None,
            None,
            1.0,
            full_scope,
        );
        assert_eq!(scratch.transparent_ordered.len(), 2);
        assert_eq!(scratch.transparent_entry_count(), 1);
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[0], &fading));
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[1], &sibling));

        let bsp = BspVisibility::Split {
            axis: 0,
            split: 0.,
            left_max: 0.,
            right_min: 0.,
            left: Box::new(BspVisibility::Leaf {
                min: [-3., -2., -4.],
                max: [0., 2., -1.],
            }),
            right: Box::new(BspVisibility::Leaf {
                min: [0., -2., -4.],
                max: [3., 2., -1.],
            }),
        };
        camera.set_aspect(1.);
        camera.transform_mut().set_position(&Vec3::new(-1., 0., 0.));
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(-3., 0., -2.));
        entity.update_world_transform(&Transform::new());
        scratch.bucketize_visible(
            &[entity.clone()],
            &camera,
            true,
            None,
            None,
            1.0,
            full_scope,
        );
        assert_eq!(scratch.transparent_ordered.len(), 2);
        scratch.bucketize_visible(
            &[entity.clone()],
            &camera,
            true,
            None,
            Some(&bsp),
            1.0,
            full_scope,
        );
        assert!(scratch.transparent_ordered.is_empty());

        camera
            .transform_mut()
            .set_position(&Vec3::new(-0.75, 0., 0.));
        scratch.bucketize_visible(
            &[entity.clone()],
            &camera,
            true,
            None,
            Some(&bsp),
            1.0,
            full_scope,
        );
        assert_eq!(scratch.transparent_ordered.len(), 2);
        assert_eq!(scratch.transparent_entry_count(), 1);

        let other_draw = make_object(0.);
        let other = CoreEntity::create("second deferred atomic".into(), true);
        let owner = Rc::new(());
        let mut other_component = RenderingComponent::new();
        other_component.push_render_object(RenderObjectHandle::from_vulkan(other_draw.clone()));
        other_component.set_deferred_atomic((0, 1), sphere);
        other_component.set_deferred_queue_owner(Some(&owner));
        other.set_rendering_component(Some(Rc::new(other_component)));
        other
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(-3., 0., -2.));
        other.update_world_transform(&Transform::new());
        component.set_deferred_queue_owner(Some(&owner));

        let scene = CoreScene::new();
        for root in [&entity, &other] {
            root.inner::<CoreEntity>()
                .set_deferred_atomic_ordinal(Some(0));
            scene.track_deferred_frame(root);
            root.inner::<CoreEntity>().mark_deferred_frame();
        }
        scene.sync_deferred_frames();
        let entities = [entity.clone(), other.clone()];
        scratch.bucketize_visible(&entities, &camera, true, None, Some(&bsp), 1.0, full_scope);
        assert_eq!(scratch.transparent_ordered.len(), 3);
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[0], &fading));
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[1], &sibling));

        other.inner::<CoreEntity>().mark_deferred_frame();
        scene.sync_deferred_frames();
        scratch.bucketize_visible(&entities, &camera, true, None, Some(&bsp), 1.0, full_scope);
        assert_eq!(scratch.transparent_ordered.len(), 3);
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[0], &other_draw));
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[1], &fading));
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[2], &sibling));

        // The group order is independent of draw registration and individual writes.
        scene.track_deferred_frame_group([&other, &entity].into_iter());
        for root in [&other, &entity] {
            root.inner::<CoreEntity>().mark_deferred_frame();
            scene.sync_deferred_frames();
            scratch.bucketize_visible(&entities, &camera, true, None, Some(&bsp), 1.0, full_scope);
            assert_eq!(scratch.transparent_entry_count(), 2);
            assert!(Rc::ptr_eq(&scratch.transparent_ordered[0], &other_draw));
            assert!(Rc::ptr_eq(&scratch.transparent_ordered[1], &fading));
            assert!(Rc::ptr_eq(&scratch.transparent_ordered[2], &sibling));
        }

        let untracked = CoreEntity::create("untracked deferred atomic".into(), true);
        let untracked_draw = make_object(0.);
        let mut untracked_component = RenderingComponent::new();
        untracked_component
            .push_render_object(RenderObjectHandle::from_vulkan(untracked_draw.clone()));
        untracked_component.set_deferred_atomic((0, 2), sphere);
        untracked.set_rendering_component(Some(Rc::new(untracked_component)));
        let entities = [entity.clone(), other.clone(), untracked.clone()];
        untracked
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., -2.));
        untracked.update_world_transform(&Transform::new());
        scratch.bucketize_visible(&entities, &camera, true, None, Some(&bsp), 1.0, full_scope);
        assert_eq!(scratch.transparent_entry_count(), 2);
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[0], &other_draw));

        untracked
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(-3., 0., -2.));
        untracked.update_world_transform(&Transform::new());
        scratch.bucketize_visible(&entities, &camera, true, None, Some(&bsp), 1.0, full_scope);
        assert_eq!(scratch.transparent_entry_count(), 3);
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[0], &fading));
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[3], &untracked_draw));

        component.clear_deferred_atomic();
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., 0.));
        entity.update_world_transform(&Transform::new());
    }
    let mut per_frame = PerFrameUniformBuffer::new(&Mat44::new_identity(), &Mat44::new_identity());
    per_frame.set_lighting([1.; 3], &[]);
    let ubo =
        Buffer::new_dynamic_buffer_with_data(allocator, BufferType::Uniform, &[per_frame]).unwrap();
    let ubos = [ubo];
    let frame_sets = descriptors
        .allocate_per_frame_descriptor_sets(&ubos)
        .unwrap();
    let mut frames = [
        DrawFrame::new(allocator, descriptors, manager),
        DrawFrame::new(allocator, descriptors, manager),
    ];
    let set_alpha = |alpha: Option<f32>| {
        if color_override {
            fading.set_color_override(
                alpha.map(|alpha| [255, 255, 255, (alpha * 255.).round().clamp(0., 255.) as u8]),
            )
        } else {
            fading.set_alpha_override(alpha)
        }
    };
    let half = if color_override { 128. / 255. } else { 0.5 };
    let quarter = if color_override { 64. / 255. } else { 0.25 };
    assert!(set_alpha(Some(half)));
    frames[0].prepare(&[entity.clone()]);
    let translucent = fading.material_rc().clone();
    assert!(set_alpha(Some(quarter)));
    frames[1].prepare(&[entity.clone()]);
    let mut render =
        |frame: &DrawFrame, selected: &Rc<VulkanMaterial>, alpha: f32, tint: [f32; 4]| {
            let pixels = target.render_with(1., |device, cb, pipelines| {
                // Drawing the faded half twice also verifies disabled depth writes.
                for (object, material) in [
                    (&fading, selected),
                    (&fading, selected),
                    (&sibling, &material),
                ] {
                    let pipeline = pipelines.create_pipeline_if_not_exist(material);
                    device.cmd_bind_pipeline(
                        cb,
                        vk::PipelineBindPoint::GRAPHICS,
                        pipeline.vk_pipeline(),
                    );
                    device.cmd_bind_vertex_buffers(cb, 0, &[frame.vertex_buffer(object)], &[0]);
                    device.cmd_bind_descriptor_sets(
                        cb,
                        vk::PipelineBindPoint::GRAPHICS,
                        pipeline.pipeline_layout().vk_pipeline_layout(),
                        0,
                        &[
                            frame_sets[0],
                            frame.descriptor_set(),
                            object.vk_descriptor_set(),
                            frame.material_descriptor_set(material),
                        ],
                        &[frame.get_offset(object.dub_index()) as u32],
                    );
                    unsafe {
                        device.vk_device().cmd_draw(cb, 6, 1, 0, 0);
                    }
                }
            });
            let texture_coverage = if rejected {
                0.
            } else {
                texture_alpha as f32 / 255.
            };
            let coverage = 1. - (1. - alpha * texture_coverage).powi(2);
            let expected = |coverage: f32, tint: [f32; 4]| {
                std::array::from_fn::<_, 4, _>(|i| {
                    (tint[i] * 255. * coverage + [20., 40., 60., 80.][i] * (1. - coverage)).round()
                        as u8
                })
            };
            let faded_pixel = expected(coverage, tint);
            let sibling_pixel = expected(texture_coverage, authored_tint);
            for y in 0..4 {
                for x in 0..4 {
                    let expected = if x < 2 { faded_pixel } else { sibling_pixel };
                    let actual = &pixels[(y * 4 + x) * 4..(y * 4 + x + 1) * 4];
                    assert!(
                        actual
                            .iter()
                            .zip(expected)
                            .all(|(&a, b)| a.abs_diff(b) <= 1),
                        "alpha={alpha} pixel=({x},{y}) actual={actual:?} expected={expected:?}"
                    );
                }
            }
        };
    render(&frames[0], &translucent, half, [1.; 4]);
    render(&frames[1], &translucent, quarter, [1.; 4]);
    if program == ShaderProgram::TexturedNoLight {
        assert!(fading.set_camera_clip(Some(([0.; 3], 1200.))));
        let update_clip = |distance| {
            fading.update_camera_clip(&Mat44::new_identity(), &Vec3::new(distance, 0., 0.));
        };
        update_clip(1175.);
        frames[1].prepare(&[entity.clone()]);
        let fade = 127. / 255.;
        assert_eq!(
            fading.material().params().tint,
            [fade, fade, fade, quarter * fade]
        );
        render(
            &frames[1],
            &translucent,
            quarter * fade,
            [fade, fade, fade, 1.],
        );
        update_clip(1200.);
        assert!(!fading.camera_clipped());
        assert_eq!(fading.material().params().tint, [0.; 4]);
        frames[1].prepare(&[entity.clone()]);
        render(&frames[1], &translucent, 0., [1.; 4]);
        update_clip(1201.);
        assert!(fading.camera_clipped());
        assert!(fading.set_camera_clip(Some(([0.; 3], 1800.))));
        update_clip(1201.);
        assert!(!fading.camera_clipped());
        assert!(fading.set_camera_clip(None));
    }
    assert!(set_alpha(Some(-0.25)));
    frames[1].prepare(&[entity.clone()]);
    render(&frames[1], &translucent, 0., [1.; 4]);
    if color_override {
        assert!(set_alpha(Some(1.)));
        frames[1].prepare(&[entity.clone()]);
        let restored = fading.material_rc().clone();
        assert_eq!(restored.key(), material.key());
        render(&frames[1], &restored, 1., [1.; 4]);
    }
    assert!(set_alpha(None));
    frames[1].prepare(&[entity]);
    render(&frames[1], &material, 1., authored_tint);
    render(&frames[0], &translucent, half, [1.; 4]);
    descriptors.free_per_frame_descriptor_sets(&frame_sets);
}

fn check_pal5_water_low(
    device: &Rc<Device>,
    allocator: &Rc<vk_mem::Allocator>,
    runner: &Rc<AdhocCommandRunner>,
    descriptors: &Rc<DescriptorManager>,
    manager: &Arc<DynamicUniformBufferManager>,
    shaders: &VulkanShaderCache,
    textures: &mut VulkanTextureStore,
    target: &mut QuadReadback<'_>,
) {
    use crate::{
        comdef::IEntityExt,
        math::{Mat44, Transform, Vec3},
        rendering::{MaterialParams, VertexComponents, vulkan::culling::FrameScratch},
        scene::{Camera, CoreEntity, WaterReflectionScope},
    };

    // 1. GPU pixel verification for retail `Shader/waterX2Low.psh` (`emissive[3] = 5.0`)
    //    vs. full `Shader/waterX2.psh` (`emissive[3] = 3.0`).
    //    Bump = (0, 0, 255, 255) -> `bump = (0, 0) * 0.5 - 1.0 = (-1, -1)`, so
    //    `distortedUv = screenUv + (-0.02, -0.02)`.
    //    At pixel (2, 2) of the 4x4 target: `screenUv = (0.625, 0.625)` (texel 40 in 64x64)
    //    and `distortedUv = (0.605, 0.605)` (texel 38 in 64x64).
    let bump = TextureStore::get_or_update_straight("test::pal5-water-low-bump", || {
        image::RgbaImage::from_raw(2, 2, [0, 0, 255, 255].repeat(4))
    });
    // Low-alpha coverage mask (r = 64/255 ≈ 0.251): waterX2Low must ignore it and
    // output alpha = 1.0, whereas full waterX2 uses it for alpha blending.
    let mask = TextureStore::get_or_update_straight("test::pal5-water-low-mask", || {
        image::RgbaImage::from_raw(2, 2, [64, 64, 64, 255].repeat(4))
    });
    let refl_pixels: Vec<u8> = [160u8, 200, 100, 255].repeat(16);
    let refl_tex =
        VulkanTexture::from_buffer(&refl_pixels, 4, 4, 4, device, allocator, runner).unwrap();
    let nearest_sampler = device
        .create_sampler(
            &vk::SamplerCreateInfo::default()
                .mag_filter(vk::Filter::NEAREST)
                .min_filter(vk::Filter::NEAREST)
                .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE),
        )
        .unwrap();

    let tint = [0.5f32, 0.8, 0.4, 0.25];
    let wave_color = [0.2f32, 0.3, 0.9, 0.08];
    let base_rgb = [40u8, 180, 220];
    let distorted_rgb = [200u8, 100, 40];
    let refl_rgb = [160u8, 200, 100];

    let mut quad_bytes = Vec::new();
    let prelight_argb = 0x40FF_FFFFu32; // low vertex alpha (64/255) to verify waterX2Low ignores it
    for (x, y) in [
        (-1.0f32, -1.0f32),
        (1.0, -1.0),
        (-1.0, 1.0),
        (-1.0, 1.0),
        (1.0, -1.0),
        (1.0, 1.0),
    ] {
        for v in [x, y, 0.5] {
            quad_bytes.extend_from_slice(&v.to_le_bytes());
        }
        quad_bytes.extend_from_slice(&prelight_argb.to_le_bytes());
        for uv in [0.5f32, 0.5] {
            quad_bytes.extend_from_slice(&uv.to_le_bytes());
        }
    }

    let render_water = |profile: f32,
                        distorted_a: u8,
                        textures: &mut VulkanTextureStore,
                        target: &mut QuadReadback<'_>|
     -> [u8; 4] {
        let mut refr_pixels = Vec::with_capacity(64 * 64 * 4);
        for _y in 0..64 {
            for x in 0..64 {
                if x < 39 {
                    refr_pixels.extend_from_slice(&[
                        distorted_rgb[0],
                        distorted_rgb[1],
                        distorted_rgb[2],
                        distorted_a,
                    ]);
                } else {
                    refr_pixels.extend_from_slice(&[base_rgb[0], base_rgb[1], base_rgb[2], 255]);
                }
            }
        }
        let refr_tex =
            VulkanTexture::from_buffer(&refr_pixels, 64, 64, 64, device, allocator, runner)
                .unwrap();

        let per_frame = PerFrameUniformBuffer::new(&Mat44::new_identity(), &Mat44::new_identity());
        let ubos =
            [
                Buffer::new_dynamic_buffer_with_data(allocator, BufferType::Uniform, &[per_frame])
                    .unwrap(),
            ];
        let frame_sets = descriptors
            .allocate_per_frame_descriptor_sets(&ubos)
            .unwrap();
        descriptors.write_water_reflection_binding(
            frame_sets[0],
            refl_tex.image_view().vk_image_view(),
            nearest_sampler,
        );
        descriptors.write_water_refraction_binding(
            frame_sets[0],
            refr_tex.image_view().vk_image_view(),
            nearest_sampler,
        );

        let definition = MaterialDef::builder(ShaderProgram::Pal5Water)
            .textures(vec![bump.clone(), mask.clone()])
            .blend(BlendMode::AlphaBlend)
            .depth(DepthMode::TestOnlyLessEqual)
            .cull(CullMode::None)
            .params(MaterialParams {
                tint,
                ambient: wave_color,
                alpha_ref: 1.0,
                intensity: 100.0,
                ambient_floor: 0.05,
                uv_scale: [0.01, 0.0],
                emissive: [1.0, 1.0, 1.0, profile],
                ..Default::default()
            })
            .build();
        let material = Rc::new(VulkanMaterial::new(
            &definition,
            device,
            allocator,
            runner,
            textures,
            shaders,
            descriptors,
        ));
        let object = Rc::new(
            VulkanRenderObject::new(
                VertexBuffer::new_with_data_blob(
                    VertexComponents::POSITION
                        | VertexComponents::DIFFUSE_ARGB
                        | VertexComponents::TEXCOORD,
                    quad_bytes.clone(),
                ),
                (0..6).collect(),
                material.clone(),
                false,
                allocator,
                runner,
                manager,
                descriptors,
            )
            .unwrap(),
        );
        let entity = CoreEntity::create("pal5 water GPU".into(), true);
        let mut component = RenderingComponent::new();
        component.push_render_object(RenderObjectHandle::from_vulkan(object.clone()));
        entity.set_rendering_component(Some(Rc::new(component)));
        let mut frame = DrawFrame::new(allocator, descriptors, manager);
        frame.prepare(&[entity]);
        let pixels = target.render_with(1.0, |device, cb, pipelines| {
            let pipeline = pipelines.create_pipeline_if_not_exist(&material);
            device.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, pipeline.vk_pipeline());
            device.cmd_bind_vertex_buffers(cb, 0, &[frame.vertex_buffer(&object)], &[0]);
            device.cmd_bind_descriptor_sets(
                cb,
                vk::PipelineBindPoint::GRAPHICS,
                pipeline.pipeline_layout().vk_pipeline_layout(),
                0,
                &[
                    frame_sets[0],
                    frame.descriptor_set(),
                    object.vk_descriptor_set(),
                    frame.material_descriptor_set(&material),
                ],
                &[frame.get_offset(object.dub_index()) as u32],
            );
            unsafe {
                device.vk_device().cmd_draw(cb, 6, 1, 0, 0);
            }
        });
        descriptors.free_per_frame_descriptor_sets(&frame_sets);
        // Sample pixel (x = 2, y = 2) on the 4x4 target.
        let idx = (2 * 4 + 2) * 4;
        [
            pixels[idx],
            pixels[idx + 1],
            pixels[idx + 2],
            pixels[idx + 3],
        ]
    };

    for distorted_a in [0u8, 128, 255] {
        let actual = render_water(5.0, distorted_a, textures, target);
        let a = f64::from(distorted_a) / 255.0;
        let expected: [u8; 4] = [
            (0.5 * (f64::from(distorted_rgb[0]) * (1.0 - a) + f64::from(base_rgb[0]) * a)
                + 0.5 * f64::from(refl_rgb[0]) * f64::from(tint[0]))
            .round() as u8,
            (0.5 * (f64::from(distorted_rgb[1]) * (1.0 - a) + f64::from(base_rgb[1]) * a)
                + 0.5 * f64::from(refl_rgb[1]) * f64::from(tint[1]))
            .round() as u8,
            (0.5 * (f64::from(distorted_rgb[2]) * (1.0 - a) + f64::from(base_rgb[2]) * a)
                + 0.5 * f64::from(refl_rgb[2]) * f64::from(tint[2]))
            .round() as u8,
            255,
        ];
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(&got, exp)| got.abs_diff(exp) <= 1),
            "waterX2Low distorted_a={distorted_a}: actual={actual:?} expected={expected:?}"
        );
    }

    // Control: full `waterX2.psh` (`emissive[3] = 3.0`, title/quality 2-4) uses mask.dds
    // alpha (64/255) and WaveColor rather than outputting opaque alpha=255.
    let full_actual = render_water(3.0, 0, textures, target);
    assert!(
        full_actual[3] < 200,
        "full waterX2 path must use mask alpha instead of opaque 255: actual={full_actual:?}"
    );

    unsafe {
        device.vk_device().destroy_sampler(nearest_sampler, None);
    }

    // 2. Reflection scope admission: Reflection 2 (`TerrainOnly`, 0.50x far) must admit
    //    near `TerrainSplat` while excluding props, NPCs, and far terrain beyond 0.50x far;
    //    Reflection 0-1 (`SkyOnly`) must exclude even near `TerrainSplat`.
    let mut camera = Camera::new();
    camera.set_fov43(std::f32::consts::FRAC_PI_2);
    camera.set_aspect(1.0);
    camera.set_clip_planes(1.0, 200.0);
    camera
        .transform_mut()
        .set_position(&Vec3::new(0.0, 10.0, 0.0))
        .look_at(&Vec3::new(0.0, 0.0, -10.0));
    let near_behind = Vec3::new(0.0, 20.0, -10.0);
    let far_behind = Vec3::new(0.0, 20.0, -140.0);
    let mut make_entity = |program: ShaderProgram, pos: Vec3, emissive_w: f32| {
        let material = Rc::new(VulkanMaterial::new(
            &MaterialDef::builder(program)
                .blend(if program == ShaderProgram::Pal5Water {
                    BlendMode::AlphaBlend
                } else {
                    BlendMode::Opaque
                })
                .params(MaterialParams {
                    emissive: [0.0, 0.0, 0.0, emissive_w],
                    ..Default::default()
                })
                .build(),
            device,
            allocator,
            runner,
            textures,
            shaders,
            descriptors,
        ));
        let draw = Rc::new(
            VulkanRenderObject::new(
                vertices(0.0),
                (0..6).collect(),
                material,
                false,
                allocator,
                runner,
                manager,
                descriptors,
            )
            .unwrap(),
        );
        let entity = CoreEntity::create(format!("water-scope-{program:?}"), true);
        entity.transform().borrow_mut().set_position(&pos);
        entity.update_world_transform(&Transform::new());
        let mut comp = RenderingComponent::new();
        comp.push_render_object(RenderObjectHandle::from_vulkan(draw.clone()));
        entity.set_rendering_component(Some(Rc::new(comp)));
        (entity, draw)
    };
    let (near_terrain, near_terrain_draw) =
        make_entity(ShaderProgram::TerrainSplat, near_behind, 0.0);
    let (far_terrain, _) = make_entity(ShaderProgram::TerrainSplat, far_behind, 0.0);
    let (npc, _) = make_entity(ShaderProgram::Pal5SkinLit, near_behind, 0.0);
    let (prop, _) = make_entity(ShaderProgram::TexturedDynamicLit, near_behind, 0.0);
    let (water, _) = make_entity(ShaderProgram::Pal5Water, Vec3::new(0.0, 0.0, -6.0), 3.0);
    let scene_entities = [near_terrain, far_terrain, npc, prop, water];
    let mut frame = FrameScratch::new();

    frame.bucketize_visible(
        &scene_entities,
        &camera,
        true,
        None,
        None,
        1.0,
        WaterReflectionScope::Full,
    );
    assert_eq!(
        frame.reflection_only.len(),
        4,
        "Full scope (1.0x far) must admit near/far terrain, NPC, and prop"
    );

    frame.bucketize_visible(
        &scene_entities,
        &camera,
        true,
        None,
        None,
        0.50,
        WaterReflectionScope::TerrainOnly,
    );
    assert_eq!(
        frame.reflection_only.len(),
        1,
        "TerrainOnly (0.50x far) must admit only near TerrainSplat"
    );
    assert!(
        Rc::ptr_eq(&frame.reflection_only[0], &near_terrain_draw),
        "TerrainOnly admitted object must be the near TerrainSplat"
    );

    frame.bucketize_visible(
        &scene_entities,
        &camera,
        true,
        None,
        None,
        1.0,
        WaterReflectionScope::SkyOnly,
    );
    assert!(
        frame.reflection_only.is_empty(),
        "SkyOnly must exclude even TerrainSplat from reflection_only"
    );
}

#[derive(serde::Deserialize)]
struct AuthoredQuadFrames {
    width: u32,
    height: u32,
    textures: Vec<AuthoredTexture>,
    frames: Vec<AuthoredFrame>,
}

#[derive(serde::Deserialize)]
struct AuthoredTexture {
    name: String,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

#[derive(serde::Deserialize)]
struct AuthoredFrame {
    case: usize,
    frame: usize,
    draws: Vec<AuthoredDraw>,
}

#[derive(serde::Deserialize)]
struct AuthoredDraw {
    vertices: Vec<u8>,
    matrix: [[f32; 4]; 4],
    material_slot: usize,
    texture: usize,
}

#[derive(Clone, Copy)]
struct ReferenceVertex {
    clip: [f64; 4],
    uv: [f64; 2],
    color: [f64; 4],
}

struct ReferenceTriangle {
    vertices: [ReferenceVertex; 3],
    screen: [[f64; 2]; 3],
    texture: usize,
    slot: usize,
}

fn reference_triangles(frame: &AuthoredFrame, extent: vk::Extent2D) -> Vec<ReferenceTriangle> {
    let mut triangles = Vec::new();
    for draw in &frame.draws {
        assert_eq!(draw.vertices.len() % 72, 0);
        for bytes in draw.vertices.chunks_exact(72) {
            let mut polygon: Vec<_> = bytes
                .chunks_exact(24)
                .map(|vertex| {
                    let xyz: [f32; 4] = std::array::from_fn(|axis| {
                        if axis == 3 {
                            1.
                        } else {
                            f32::from_le_bytes(vertex[axis * 4..axis * 4 + 4].try_into().unwrap())
                        }
                    });
                    let mut clip: [f64; 4] = std::array::from_fn(|axis| {
                        f64::from((0..4).map(|i| xyz[i] * draw.matrix[i][axis]).sum::<f32>())
                    });
                    clip[1] = -clip[1];
                    let argb = u32::from_le_bytes(vertex[12..16].try_into().unwrap());
                    ReferenceVertex {
                        clip,
                        uv: std::array::from_fn(|i| {
                            f64::from(f32::from_le_bytes(
                                vertex[16 + i * 4..20 + i * 4].try_into().unwrap(),
                            ))
                        }),
                        color: [16, 8, 0, 24].map(|shift| f64::from((argb >> shift) & 255) / 255.),
                    }
                })
                .collect();
            // Clip homogeneous attributes before perspective interpolation.
            for plane in 0..6 {
                let distance = |v: ReferenceVertex| match plane {
                    0 => v.clip[0] + v.clip[3],
                    1 => v.clip[3] - v.clip[0],
                    2 => v.clip[1] + v.clip[3],
                    3 => v.clip[3] - v.clip[1],
                    4 => v.clip[2],
                    _ => v.clip[3] - v.clip[2],
                };
                let mut clipped = Vec::new();
                for i in 0..polygon.len() {
                    let a = polygon[i];
                    let b = polygon[(i + 1) % polygon.len()];
                    let da = distance(a);
                    let db = distance(b);
                    if da >= 0. {
                        clipped.push(a);
                    }
                    if (da >= 0.) != (db >= 0.) {
                        let t = da / (da - db);
                        clipped.push(ReferenceVertex {
                            clip: std::array::from_fn(|i| a.clip[i] + t * (b.clip[i] - a.clip[i])),
                            uv: std::array::from_fn(|i| a.uv[i] + t * (b.uv[i] - a.uv[i])),
                            color: std::array::from_fn(|i| {
                                a.color[i] + t * (b.color[i] - a.color[i])
                            }),
                        });
                    }
                }
                polygon = clipped;
            }
            for i in 2..polygon.len() {
                let vertices = [polygon[0], polygon[i - 1], polygon[i]];
                if vertices.iter().any(|v| v.clip[3] <= 0.) {
                    continue;
                }
                let screen = vertices.map(|v| {
                    [
                        (v.clip[0] / v.clip[3] + 1.) * f64::from(extent.width) / 2.,
                        (v.clip[1] / v.clip[3] + 1.) * f64::from(extent.height) / 2.,
                    ]
                });
                triangles.push(ReferenceTriangle {
                    vertices,
                    screen,
                    texture: draw.texture,
                    slot: draw.material_slot,
                });
            }
        }
    }
    triangles
}

fn reference_pixel(
    triangles: &[ReferenceTriangle],
    textures: &[AuthoredTexture],
    point: [f64; 2],
) -> Option<[u8; 4]> {
    let cross = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| {
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    };
    let mut result = [20u8, 40, 60, 80];
    for triangle in triangles {
        let [a, b, c] = triangle.screen;
        let area = cross(a, b, c);
        if area.abs() < 1e-10 {
            continue;
        }
        let bary = [cross(b, c, point), cross(c, a, point), cross(a, b, point)].map(|w| w / area);
        let distances: [f64; 3] = std::array::from_fn(|i| {
            let start = triangle.screen[(i + 1) % 3];
            let end = triangle.screen[(i + 2) % 3];
            bary[i] * area.abs() / (end[0] - start[0]).hypot(end[1] - start[1])
        });
        // Vulkan subpixel snapping/edge ownership is not a D3D9 pixel oracle.
        if distances.iter().all(|&d| d >= -0.03) && distances.iter().any(|d| d.abs() < 0.03) {
            return None;
        }
        if bary.iter().any(|&w| w < 0.) {
            continue;
        }
        let vertices = triangle.vertices;
        let depth: f64 = (0..3)
            .map(|i| bary[i] * vertices[i].clip[2] / vertices[i].clip[3])
            .sum();
        if triangle.slot >= 2 && depth >= 1. {
            continue;
        }
        let weights: [f64; 3] = std::array::from_fn(|i| bary[i] / vertices[i].clip[3]);
        let total: f64 = weights.iter().sum();
        let uv: [f64; 2] = std::array::from_fn(|axis| {
            (0..3)
                .map(|i| weights[i] * vertices[i].uv[axis])
                .sum::<f64>()
                / total
        });
        let diffuse: [f64; 4] = std::array::from_fn(|axis| {
            (0..3)
                .map(|i| weights[i] * vertices[i].color[axis])
                .sum::<f64>()
                / total
        });
        let texture = &textures[triangle.texture];
        let texel = [
            uv[0] * f64::from(texture.width) - 0.5,
            uv[1] * f64::from(texture.height) - 0.5,
        ];
        let frac = texel.map(|v| v - v.floor());
        let mut source = [0.; 4];
        for y in 0..2 {
            for x in 0..2 {
                let weight = (if x == 0 { 1. - frac[0] } else { frac[0] })
                    * (if y == 0 { 1. - frac[1] } else { frac[1] });
                let u = (texel[0].floor() as i64 + x).rem_euclid(i64::from(texture.width)) as usize;
                let v =
                    (texel[1].floor() as i64 + y).rem_euclid(i64::from(texture.height)) as usize;
                for channel in 0..4 {
                    source[channel] += weight
                        * f64::from(texture.rgba[(v * texture.width as usize + u) * 4 + channel])
                        / 255.;
                }
            }
        }
        for channel in 0..4 {
            source[channel] *= diffuse[channel];
        }
        let destination = if triangle.slot % 2 == 0 {
            1.
        } else {
            1. - source[3]
        };
        for channel in 0..4 {
            result[channel] = (source[channel] * source[3] * 255.
                + f64::from(result[channel]) * destination)
                .round()
                .clamp(0., 255.) as u8;
        }
    }
    Some(result)
}

#[test]
fn authored_pixel_reference_matches_independent_native_recipe_controls() {
    let texture = AuthoredTexture {
        name: "test::pal3-quad-pixel-reference".into(),
        width: 2,
        height: 2,
        rgba: vec![
            200, 100, 50, 128, 10, 230, 70, 255, 250, 50, 90, 255, 50, 250, 10, 255,
        ],
    };
    let def = MaterialDef::builder(ShaderProgram::Pal3Quad)
        .textures(vec![TextureStore::get_or_update_straight(
            &texture.name,
            || Some(image::RgbaImage::from_raw(2, 2, texture.rgba.clone()).unwrap()),
        )])
        .blend(BlendMode::Additive)
        .depth(DepthMode::TestOnly)
        .cull(CullMode::None)
        .build();
    for perspective in [false, true] {
        for slot in 0..4 {
            for depth in [0.4, 1.5] {
                let mut native = [[0.; 4]; 4];
                for i in 0..4 {
                    native[i][i] = 1.;
                }
                native[3][0] = 0.5;
                native[3][1] = 0.5;
                let packet = draw(depth, def.clone(), native, perspective);
                let input = AuthoredFrame {
                    case: 0,
                    frame: 0,
                    draws: vec![AuthoredDraw {
                        vertices: packet.vertices().data().to_vec(),
                        matrix: *packet.local_to_clip(),
                        material_slot: slot,
                        texture: 0,
                    }],
                };
                let triangles = reference_triangles(
                    &input,
                    vk::Extent2D {
                        width: 4,
                        height: 4,
                    },
                );
                let expected = if depth < 1. {
                    expected_pixel([slot % 2 == 0])
                } else {
                    [20, 40, 60, 80]
                };
                let actual =
                    reference_pixel(&triangles, std::slice::from_ref(&texture), [3.5, 0.5])
                        .unwrap();
                assert!(
                    actual
                        .iter()
                        .zip(expected)
                        .all(|(&a, b)| a.abs_diff(b) <= 1)
                );
                assert_eq!(
                    reference_pixel(&triangles, std::slice::from_ref(&texture), [0.5, 3.5]),
                    Some([20, 40, 60, 80])
                );
            }
        }
    }
}
