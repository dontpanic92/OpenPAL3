use super::super::allocator::DeviceAllocator;
use crate::rendering::{
    BlendMode, ClipSpaceQuadDraw, CullMode, DepthMode, MaterialDef, ProgramDesc, RenderObject,
    RenderObjectHandle, RenderingComponent, TEXTURED_DUAL_UV_PROGRAM, TEXTURED_DYNAMIC_LIT_PROGRAM,
    TEXTURED_LIGHTMAP_PROGRAM, TEXTURED_NO_LIGHT_PROGRAM, TextureStore, VertexBuffer,
    VertexComponents,
    vulkan::{
        adhoc_command_runner::AdhocCommandRunner,
        buffer::{Buffer, BufferType},
        creation_helpers,
        descriptor_managers::DescriptorManager,
        device::Device,
        draw_frame::DrawFrame,
        image::Image,
        image_view::ImageView,
        instance::Instance,
        material::VulkanMaterial,
        pipeline_manager::PipelineManager,
        render_object::VulkanRenderObject,
        render_pass::RenderPass,
        shader_cache::VulkanShaderCache,
        texture::VulkanTextureStore,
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
) -> ClipSpaceQuadDraw {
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
    ClipSpaceQuadDraw::new(vertices, material, native).unwrap()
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
fn pal4_model_color_gpu_composes_clipping_and_preserves_cutouts_and_shared_frames() {
    check_quad_gpu(None, Some(&TEXTURED_NO_LIGHT_PROGRAM));
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn dual_uv_gpu_preserves_mask_lighting_and_read_only_scene_depth() {
    check_quad_gpu(None, Some(&TEXTURED_DUAL_UV_PROGRAM));
}

#[test]
#[ignore = "requires a Vulkan device"]
fn pal5_tree_gpu_interpolates_vertex_lighting_without_sampling_shadows() {
    check_quad_gpu(None, Some(&TEXTURED_DYNAMIC_LIT_PROGRAM));
}

fn check_quad_gpu(authored: Option<AuthoredQuadFrames>, opacity: Option<&'static ProgramDesc>) {
    check_quad_gpu_with_weighted(authored, opacity, None);
}

#[test]
#[ignore = "requires Vulkan and PAL5_WEIGHTED_TEST_SPIRV pointing to the shared build output"]
fn pal5_weighted_color_matches_cpu_in_main_and_mirror_views() {
    let dir = std::env::var_os("PAL5_WEIGHTED_TEST_SPIRV")
        .expect("set PAL5_WEIGHTED_TEST_SPIRV to the PAL5-enabled shared crate OUT_DIR");
    check_quad_gpu_with_weighted(None, None, Some(std::path::Path::new(&dir)));
}

fn check_quad_gpu_with_weighted(
    authored: Option<AuthoredQuadFrames>,
    opacity: Option<&'static ProgramDesc>,
    weighted_shaders: Option<&std::path::Path>,
) {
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
    let allocator = DeviceAllocator::new(device.clone()).unwrap();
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
        )
        .unwrap();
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
        let mut pipelines = PipelineManager::try_new(
            device.clone(),
            &descriptors,
            color.vk_format(),
            depth.vk_format(),
            extent,
        )
        .unwrap();
        let mut readback =
            Buffer::new_staging_dst(&allocator, (extent.width * extent.height * 4) as usize)
                .unwrap();
        let identity = crate::math::Mat44::new_identity();
        let mut fog = PerFrameUniformBuffer::new(&identity, &identity);
        fog.set_fog(Some(crate::scene::Fog::new([0., 1., 0.], 1., 2.)));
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
        if let Some(dir) = weighted_shaders {
            use super::super::swapchain::SwapChain;
            use crate::components::mesh::skinned_mesh::SkinMatrix;
            use crate::math::{Mat44, Vec3};
            use crate::rendering::{
                FilterMode, MaterialParams, SamplerDef, VulkanProgramArtifacts,
            };
            let load = |file| -> &'static [u8] { std::fs::read(dir.join(file)).unwrap().leak() };
            let program: &'static ProgramDesc = Box::leak(Box::new(ProgramDesc {
                id: "test.pal5_skin",
                vertex_components: VertexComponents::POSITION
                    | VertexComponents::NORMAL
                    | VertexComponents::TEXCOORD,
                custom_spec_constants: &[(6, 1)],
                shadow_caster: crate::rendering::ShadowCasterPolicy::CutoutTransformUv,
                vulkan: VulkanProgramArtifacts::SpirvWithWeightedSkin {
                    vert: load("pal5_actor_lit.vert.spv"),
                    frag: load("pal5_actor_lit.frag.spv"),
                    weighted_vert: load("pal5_actor_lit_weighted.vert.spv"),
                },
                ..TEXTURED_DYNAMIC_LIT_PROGRAM
            }));
            let texture = TextureStore::get_or_update("test::weighted-skin", || {
                image::RgbaImage::from_raw(2, 1, vec![255, 255, 255, 255, 255, 255, 255, 0])
            });
            let alpha_pair_texture =
                TextureStore::get_or_update("test::weighted-alpha-pair", || {
                    image::RgbaImage::from_raw(2, 1, vec![255, 255, 255, 250, 255, 255, 255, 128])
                });
            let mut lit = PerFrameUniformBuffer::new(&identity, &identity);
            lit.set_sun(Some(([0.3, 0.5, 1.], [1., 1., 1.])));
            let mut mirror = Mat44::new_identity();
            mirror[1][1] = -1.;
            mirror[1][3] = -0.35;
            let mut reflected = PerFrameUniformBuffer::new(&mirror, &identity);
            reflected.set_sun(Some(([0.3, 0.5, 1.], [1., 1., 1.])));
            reflected.set_harbor_reflection_world_clip(-0.4);
            let uniforms = [lit, reflected].map(|u| {
                Buffer::new_dynamic_buffer_with_data(&allocator, BufferType::Uniform, &[u]).unwrap()
            });
            let sets = descriptors
                .allocate_per_frame_descriptor_sets(&uniforms)
                .unwrap();
            let mut first = identity;
            first[0][3] = -0.1;
            let mut second = identity;
            second[0][3] = 0.2;
            second[0][2] = 0.4;
            let palette = Rc::new(vec![SkinMatrix::new(first), SkinMatrix::new(second)]);
            let mut coverage = Vec::new();
            for blend in [
                BlendMode::Opaque,
                BlendMode::AlphaTest,
                BlendMode::AlphaBlend,
            ] {
                let split = blend == BlendMode::AlphaBlend;
                let mut sampler = SamplerDef::default();
                sampler.mag_filter = FilterMode::Nearest;
                sampler.min_filter = FilterMode::Nearest;
                let def = MaterialDef::builder(program)
                    .blend(blend)
                    .depth(if split {
                        DepthMode::TestOnlyLessEqual
                    } else {
                        DepthMode::TestWriteLessEqual
                    })
                    .cull(CullMode::None)
                    .params(MaterialParams {
                        alpha_ref: if blend == BlendMode::AlphaTest {
                            0.5
                        } else {
                            0.0
                        },
                        two_pass_alpha_split: split.then_some(250),
                        casts_shadow: split,
                        ..Default::default()
                    })
                    .textures_with_samplers(
                        vec![if split {
                            alpha_pair_texture.clone()
                        } else {
                            texture.clone()
                        }],
                        vec![sampler],
                    )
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
                let vertices = VertexBuffer::new_with_data_blob(
                    program.vertex_components,
                    [
                        [-0.9f32, -0.8, 0.2, 0., 0., 1., 0.02, 0.5],
                        [0.8, -0.8, 0.2, 0., 0.6, 0.8, 0.98, 0.5],
                        [0.8, 0.9, 0.2, 0., 0., 1., 0.98, 0.5],
                        [-0.9, 0.9, 0.2, 0., 0.6, 0.8, 0.02, 0.5],
                    ]
                    .into_iter()
                    .flatten()
                    .flat_map(f32::to_ne_bytes)
                    .collect(),
                );
                let object = Rc::new(
                    VulkanRenderObject::new(
                        vertices.clone(),
                        vec![0, 1, 2, 0, 2, 3],
                        material,
                        true,
                        &allocator,
                        &runner,
                        &manager,
                        &descriptors,
                    )
                    .unwrap(),
                );
                assert!(object.supports_weighted_skin());
                assert_eq!(object.weighted_skin_needs_exact_bounds(), split);
                let ids = [[0, usize::MAX, 1, usize::MAX]; 4];
                let weights = [[0.25, 0., 0.75, 0.]; 4];
                let pose = |mut vb: std::cell::RefMut<'_, VertexBuffer>| {
                    for i in 0..vb.count() {
                        let p = vertices.position(i).unwrap();
                        let n = vertices.normal(i).unwrap();
                        let (a, b) = (palette[0].position(p), palette[1].position(p));
                        let p = Vec3::new(
                            a.x * 0.25 + b.x * 0.75,
                            a.y * 0.25 + b.y * 0.75,
                            a.z * 0.25 + b.z * 0.75,
                        );
                        let n = Vec3::new(n.x + 0.3 * n.z, n.y, n.z);
                        vb.set_component(i, VertexComponents::POSITION, |v: &mut Vec3| *v = p);
                        vb.set_component(i, VertexComponents::NORMAL, |v: &mut Vec3| *v = n);
                    }
                };
                let visible = [(object.clone(), PerInstanceUniformBuffer::_new(&identity))];
                let mut frame = DrawFrame::new(&allocator, &descriptors, &manager);
                let prep = |frame: &mut DrawFrame| {
                    frame
                        .prepare_visible_with_quads(
                            &visible,
                            &[],
                            &[],
                            &[],
                            &crate::rendering::DefaultScenePreparer,
                        )
                        .unwrap()
                };
                let draw = |target: &mut QuadReadback, frame: &DrawFrame, set| {
                    target.render_with(1., |dev, cb, pipelines| {
                        SwapChain::bind_scene_set(
                            dev,
                            pipelines,
                            cb,
                            set,
                            [std::slice::from_ref(&object), &[], &[]],
                        )
                        .unwrap();
                        SwapChain::draw_bucket(dev, pipelines, cb, [&object].into_iter(), frame)
                            .unwrap();
                    })
                };
                object.update_vertices(&pose);
                let cpu_bounds = object.local_aabb();
                let cpu_centroid = object.local_centroid();
                prep(&mut frame);
                let cpu = [
                    draw(&mut target, &frame, sets[0]),
                    draw(&mut target, &frame, sets[1]),
                ];
                assert_ne!(cpu[0], cpu[1], "mirrored view must affect the draw");
                let coarse = ([-1.2; 3], [1.2; 3]);
                object.set_weighted_skin(&vertices, &ids, &weights, &palette, 3, coarse);
                if split {
                    assert!(object.weighted_bounds_pending());
                    assert_eq!(object.local_centroid(), cpu_centroid);
                    assert!(!object.weighted_bounds_pending());
                    assert_eq!(object.local_aabb(), cpu_bounds);
                    check_weighted_color_bounds_shadow_admission(&object, coarse, || {
                        object.set_weighted_skin(&vertices, &ids, &weights, &palette, 3, coarse);
                    });
                }
                prep(&mut frame);
                assert!(frame.color_draw_buffers(&object).2);
                for (pixels, set) in cpu.iter().zip(&sets) {
                    let actual = draw(&mut target, &frame, *set);
                    assert!(
                        actual.iter().zip(pixels).all(|(a, b)| a.abs_diff(*b) <= 1),
                        "{blend:?}: {actual:?} != {pixels:?}"
                    );
                }
                if split {
                    let mut moved = identity;
                    moved[0][3] = 2.0;
                    let moved = Rc::new(vec![SkinMatrix::new(moved); 2]);
                    object.set_weighted_skin(&vertices, &ids, &weights, &moved, 3, coarse);
                    assert!(object.local_aabb().unwrap().0[0] > 1.0);
                    object.set_weighted_skin(&vertices, &ids, &weights, &palette, 3, coarse);
                    assert!(object.weighted_bounds_pending());
                }
                object.update_vertices(&pose);
                assert!(!object.weighted_bounds_pending());
                assert_eq!(object.local_aabb(), cpu_bounds);
                prep(&mut frame);
                assert!(!frame.color_draw_buffers(&object).2);
                assert_eq!(draw(&mut target, &frame, sets[0]), cpu[0]);
                coverage.push(
                    cpu[0]
                        .chunks_exact(4)
                        .filter(|p| *p != [20, 40, 60, 80])
                        .count(),
                );
            }
            assert!(coverage[1] > 0 && coverage[1] < coverage[0], "{coverage:?}");
            assert_eq!(coverage[2], coverage[0], "both alpha ranges must draw");
            descriptors.free_per_frame_descriptor_sets(&sets);
        }
        let mut bounded =
            Buffer::new_dynamic_buffer_with_data(&allocator, BufferType::Vertex, &[7u8; 16])
                .unwrap();
        assert!(bounded.try_copy_memory_from(&[9u8; 17]).is_err());
        assert_eq!(bounded.read_into_vec(16), [7u8; 16]);
        if opacity.is_none() && authored.is_none() && weighted_shaders.is_none() {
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
        }
        if opacity.map(ProgramDesc::key) == Some(TEXTURED_DUAL_UV_PROGRAM.key()) {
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
        } else if opacity.map(ProgramDesc::key) == Some(TEXTURED_DYNAMIC_LIT_PROGRAM.key()) {
            let program = opacity.unwrap();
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
        } else if let Some(_program) = opacity {
            for program in [&TEXTURED_NO_LIGHT_PROGRAM, &TEXTURED_LIGHTMAP_PROGRAM] {
                for (dynamic, blend) in [
                    (true, BlendMode::AlphaTest),
                    (false, BlendMode::Opaque),
                    (false, BlendMode::AlphaBlend),
                ] {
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
        }
        device.destroy_framebuffer(framebuffer);
    }
    device.destroy_command_pool(pool);
}

fn check_weighted_color_bounds_shadow_admission(
    object: &Rc<VulkanRenderObject>,
    coarse: ([f32; 3], [f32; 3]),
    publish_pose: impl Fn(),
) {
    use super::super::{
        culling::{CullSource, FrameScratch},
        shadow_map::CascadeVolume,
    };
    use crate::{comdef::IEntityExt, math::Mat44, math::Vec3, scene::CoreEntity};

    assert!(object.shadow_local_aabb().is_none());
    let (min, max) = object.local_aabb().unwrap();
    assert!((0..3).all(|axis| coarse.0[axis] <= min[axis] && max[axis] <= coarse.1[axis]));
    let inside = CascadeVolume {
        view: Mat44::new_identity(),
        radius: 1.,
        near: 0.1,
        far: 10.,
    };
    let mut edge_view = Mat44::new_identity();
    edge_view[0][3] = -2.1;
    let edge = CascadeVolume {
        view: edge_view,
        ..inside
    };
    assert!(edge.intersects_world_aabb(coarse.0, coarse.1));
    assert!(!edge.intersects_world_aabb(min, max));

    let entity = CoreEntity::create("weighted color bounds caster".into(), true);
    let mut rendering = RenderingComponent::new();
    rendering.push_render_object(RenderObjectHandle::from_vulkan(object.clone()));
    entity.set_rendering_component(Some(Rc::new(rendering)));
    let mut scratch = FrameScratch::new();
    for early in [false, true] {
        let volumes = [inside, edge];
        scratch.early_shadow_admission = early;
        scratch.bucketize_with_skin_culling(
            CullSource::Visible(std::slice::from_ref(&entity)),
            &crate::scene::Camera::new(),
            false,
            Some(Vec3::new(0., -1., -1.)),
            None,
            1.0,
            crate::scene::WaterReflectionScope::Full,
            Some(&volumes),
        );
        scratch.cull_shadow_casters(&volumes);
        assert_eq!(scratch.shadow_casters[0].len(), 1);
        assert!(Rc::ptr_eq(&scratch.shadow_casters[0][0], object));
        assert!(scratch.shadow_casters[1].is_empty());
    }

    use crate::rendering::{
        DefaultScenePreparer, PreparedView, ScenePrepareContext, ScenePreparer,
    };

    struct PacketSortPoint;
    impl ScenePreparer for PacketSortPoint {
        fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
            DefaultScenePreparer.prepare_view(ctx)
        }

        fn main_transparent_sort_point(
            &self,
            entity: &crosscom::ComRc<crate::comdef::IEntity>,
        ) -> Option<[f32; 3]> {
            (entity.name() == "packet point").then_some([0., 0., -40.])
        }

        fn allows_deferred_transparent_bounds(&self) -> bool {
            true
        }
    }

    let packet = CoreEntity::create("packet point".into(), true);
    packet.set_rendering_component(entity.get_rendering_component());
    for (entity, z) in [(&packet, -20.), (&entity, -30.)] {
        entity
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., z));
        entity.update_world_transform(&crate::math::Transform::new());
    }
    let entities = [packet, entity];
    let camera = crate::scene::Camera::new();
    let scope = crate::scene::WaterReflectionScope::Full;
    let order = |scratch: &FrameScratch| {
        scratch
            .transparent_meta
            .iter()
            .map(|meta| meta.entity_index)
            .collect::<Vec<_>>()
    };
    scratch.bucketize_visible(&entities, &camera, false, None, None, 1., scope);
    assert_eq!(order(&scratch), [1, 0]);
    scratch.bucketize_visible(
        &entities,
        &camera,
        false,
        None,
        Some(&PacketSortPoint),
        1.,
        scope,
    );
    assert_eq!(order(&scratch), [0, 1]);
    scratch.bucketize_auxiliary_view(&entities, &camera, false, &PacketSortPoint, 1., scope);
    assert_eq!(order(&scratch), [1, 0]);

    publish_pose();
    let packet = &entities[..1];
    scratch.bucketize_visible(
        packet,
        &camera,
        false,
        None,
        Some(&PacketSortPoint),
        1.,
        scope,
    );
    assert_eq!(order(&scratch), [0]);
    assert!(object.weighted_bounds_pending());
    let candidate = scratch.build_render_candidates()[0];
    assert!(candidate.world_bounds.is_none());
    assert_eq!(candidate.camera_distance_sq, 1600.);

    scratch.capture_reflection_inputs = true;
    scratch.bucketize_visible(
        packet,
        &camera,
        false,
        None,
        Some(&PacketSortPoint),
        1.,
        scope,
    );
    assert_eq!(order(&scratch), [0]);
    assert!(!object.weighted_bounds_pending());
    let captured = scratch.transparent_meta[0];
    assert!(captured.world_bounds().is_some());
    assert!(captured.camera_distance_sq < 500.);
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
    let allocator = DeviceAllocator::new(device.clone()).unwrap();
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
    allocator: &Rc<DeviceAllocator>,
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
    frame
        .prepare_visible_with_quads(
            &instances,
            &[],
            &[],
            &[],
            &crate::rendering::DefaultScenePreparer,
        )
        .unwrap();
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
        let ops = [
            crate::rendering::vulkan::frame_plan_compiler::CompiledMainOp::DrawRange(
                0..buckets.len(),
            ),
        ];
        runner
            .run_commands_one_shot(|_, cb| {
                target
                    .record(
                        *cb,
                        viewport,
                        &probe,
                        probe.center,
                        sets[0],
                        &buckets,
                        &ops,
                        &frame,
                        &clear,
                    )
                    .unwrap()
            })
            .unwrap();
        assert_eq!(result.get(), None);
        frame.mark_color_visibility_submitted(probe.result);
        frame.resolve_color_visibility();
        assert_eq!(result.take(), Some(expected));
    }

    // Verify ReadPixel prefix & ClearAttachments semantics on the occluded point (x = 0.0):
    // 1. Prefix [0..1] (sky only, omitting occluder drawn after ReadPixel) -> visible (true).
    // 2. [0..2, Clear(color+depth), 0..1] (occluder cleared away before probe) -> visible (true).
    use crate::rendering::vulkan::frame_plan_compiler::CompiledMainOp;
    for ops in [
        vec![CompiledMainOp::DrawRange(0..1)],
        vec![
            CompiledMainOp::DrawRange(0..2),
            CompiledMainOp::ClearAttachments {
                clear_color: true,
                clear_depth: true,
            },
            CompiledMainOp::DrawRange(0..1),
        ],
    ] {
        let result = Rc::new(std::cell::Cell::new(None));
        let probe = ColorVisibilityRequest {
            center: [0.0, 0.0],
            buffer: frame.color_visibility_buffer().unwrap(),
            result: result.clone(),
        };
        runner
            .run_commands_one_shot(|_, cb| {
                target
                    .record(
                        *cb,
                        viewport,
                        &probe,
                        probe.center,
                        sets[0],
                        &buckets,
                        &ops,
                        &frame,
                        &clear,
                    )
                    .unwrap()
            })
            .unwrap();
        frame.mark_color_visibility_submitted(probe.result);
        frame.resolve_color_visibility();
        assert_eq!(
            result.take(),
            Some(true),
            "probe ops {ops:?} should see unobstructed sky"
        );
    }

    descriptors.free_per_frame_descriptor_sets(&sets);
}

fn check_scatter_retained_depth(
    device: &Rc<Device>,
    allocator: &Rc<DeviceAllocator>,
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
    draws
        .prepare_visible_with_quads(
            &[(sky.clone(), PerInstanceUniformBuffer::_new(&identity))],
            &[],
            &[],
            &[],
            &crate::rendering::DefaultScenePreparer,
        )
        .unwrap();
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
            .try_run_commands_one_shot(|_, cb| record_scatter(&mut scatter, *cb))
            .unwrap();
        let pixels = target.render_with(1., |_, cb, _| scatter.composite(cb, 0));
        let in_place = target.render_with_pass(depth, capture.vk_render_pass(), |dev, cb, _| {
            unsafe { dev.vk_device().cmd_end_render_pass(cb) };
            record_scatter(&mut scatter, cb).unwrap();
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

#[allow(dead_code)]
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

#[allow(dead_code)]
impl QuadReadback<'_> {
    fn render(&mut self, frame: &DrawFrame, depth: f32) -> Vec<u8> {
        let frame_set = self.frame_sets[usize::from(self.fog)];
        self.render_with(depth, |device, cb, pipelines| {
            frame
                .record_quads_with_frame_set(device, cb, pipelines, Some(frame_set))
                .unwrap();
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

fn check_dual_uv(
    device: &Rc<Device>,
    allocator: &Rc<DeviceAllocator>,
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
        per_frame.set_fog(fog.then_some(crate::scene::Fog::new([0.2, 0.3, 0.4], -1., 0.)));
        let ubos =
            [
                Buffer::new_dynamic_buffer_with_data(allocator, BufferType::Uniform, &[per_frame])
                    .unwrap(),
            ];
        let frame_sets = descriptors
            .allocate_per_frame_descriptor_sets(&ubos)
            .unwrap();
        let definition = MaterialDef::builder(&TEXTURED_DUAL_UV_PROGRAM)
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
            let pipeline = pipelines.create_pipeline_if_not_exist(&material).unwrap();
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

fn check_vertex_lighting(
    device: &Rc<Device>,
    allocator: &Rc<DeviceAllocator>,
    runner: &Rc<AdhocCommandRunner>,
    descriptors: &Rc<DescriptorManager>,
    manager: &Arc<DynamicUniformBufferManager>,
    shaders: &VulkanShaderCache,
    textures: &mut VulkanTextureStore,
    target: &mut QuadReadback<'_>,
    shadow_map: &super::super::shadow_map::ShadowMap,
    program: &'static ProgramDesc,
) {
    use super::super::uniform_buffers::PerInstanceUniformBuffer;
    use crate::{
        comdef::IEntityExt,
        math::{Mat44, Vec3},
        rendering::MaterialParams,
        scene::CoreEntity,
    };

    let terrain = false;
    let foliage = program.key() == TEXTURED_DYNAMIC_LIT_PROGRAM.key();
    let skin = false;
    let skin_normal = false;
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
                two_pass_alpha_split: Some(250),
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
            frame
                .prepare_visible_with_quads(
                    &draws,
                    &[],
                    &[],
                    &[],
                    &crate::rendering::DefaultScenePreparer,
                )
                .unwrap();
            let expected = (0..repetitions).fold(80.0, |dst: f32, _| {
                (a * a * 255.0 + dst * (1.0 - a)).round()
            }) as u8;
            for count in [1, 2] {
                let pixels = target.render_with(1., |device, cb, pipelines| {
                    SwapChain::bind_scene_set(device, pipelines, cb, sets[0], [&[], &[], &objects])
                        .unwrap();
                    SwapChain::draw_bucket(device, pipelines, cb, objects[..count].iter(), &frame)
                        .unwrap();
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
        let authored_depth_probe = false;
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
            frame
                .prepare_visible_with_quads(
                    &[(object.clone(), instance)],
                    &[],
                    &[],
                    &[],
                    &crate::rendering::DefaultScenePreparer,
                )
                .unwrap();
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
                let pipeline = pipelines.create_pipeline_if_not_exist(&material).unwrap();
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
            let mut probe = |depth, gloss_lift: Option<[f32; 3]>, far| {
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
                let mut custom = [[0.0; 4]; 5];
                custom[0] = gloss_lift.map_or([0.0; 4], |[r, g, b]| [r, g, b, 1.0]);
                per_frame.set_custom_params(custom);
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
            let mut fade_probe = |far, gloss_lift: Option<[f32; 3]>| {
                let mut ubo = PerFrameUniformBuffer::new(&view, &proj);
                ubo.set_lighting([ambient; 3], &[]);
                ubo.set_sun(Some(([0., 0., -1.], sun)));
                ubo.set_shadow(Some(([light; 3], [0.9 * far, far, 1.], [1., 0., 0.25, 1.])));
                ubo.use_projected_shadow_regions();
                let mut custom = [[0.0; 4]; 5];
                custom[0] = gloss_lift.map_or([0.0; 4], |[r, g, b]| [r, g, b, 1.0]);
                ubo.set_custom_params(custom);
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
                ambient_override: Some(override_rgb),
                ..original
            });
            let mut override_frame = DrawFrame::new(allocator, descriptors, manager);
            override_frame.prepare(std::slice::from_ref(&entity));
            let mut custom = [[0.0; 4]; 5];
            custom[1] = [ambient_mix, 1.0, 0.0, 0.0];
            per_frame.set_custom_params(custom);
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
                let mut custom = [[0.0; 4]; 5];
                custom[1] = [ambient_mix, 1.0, 0.0, 0.0];
                mirror.set_custom_params(custom);
                ubos[0].copy_memory_from(std::slice::from_ref(&mirror));
                assert_eq!(draw(target, &override_frame), overridden);
            }
            per_frame.set_custom_params([[0.0; 4]; 5]);
            ubos[0].copy_memory_from(std::slice::from_ref(&per_frame));
            material.update_params(original);
        }
        let authored_lift = [0.05f32, 0.1, 0.15];
        let authored: Option<Vec<u8>> = None;
        let reflected: Option<Vec<u8>> = None;
        if authored.is_some() || reflected.is_some() {
            per_frame.set_secondary_fog(crate::scene::Fog::new([0.2, 0.4, 0.6], -100., -50.));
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
            per_frame.set_secondary_fog(crate::scene::Fog::new(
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
            per_frame.set_custom_params([[0.0; 4]; 5]);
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

fn check_actor_alpha(
    device: &Rc<Device>,
    allocator: &Rc<DeviceAllocator>,
    runner: &Rc<AdhocCommandRunner>,
    descriptors: &Rc<DescriptorManager>,
    manager: &Arc<DynamicUniformBufferManager>,
    shaders: &VulkanShaderCache,
    textures: &mut VulkanTextureStore,
    target: &mut QuadReadback<'_>,
    dynamic: bool,
    blend: BlendMode,
    program: &'static ProgramDesc,
) {
    use crate::{
        comdef::IEntityExt,
        math::{Mat44, Vec3},
        scene::CoreEntity,
    };
    let color_override = true;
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
    let is_lightmap = program.key() == TEXTURED_LIGHTMAP_PROGRAM.key();
    let bound_textures = if is_lightmap {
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
            if false {
                values.extend_from_slice(&[0., 0., 1.]);
            }
            values.extend_from_slice(&[0.5, 0.5]);
            if is_lightmap {
                values.extend_from_slice(&[0.5, 0.5]);
            }
            for value in values {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        let components = VertexComponents::POSITION
            | VertexComponents::TEXCOORD
            | if is_lightmap {
                VertexComponents::TEXCOORD2
            } else {
                VertexComponents::empty()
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
            rendering::{
                DefaultScenePreparer, DeferredEntityDecision, PreparedView, ScenePrepareContext,
                ScenePreparer,
            },
            scene::Camera,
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

        struct TestDeferredPreparer {
            visible: bool,
            reverse_pass: bool,
            main_order: Option<[usize; 2]>,
        }
        impl ScenePreparer for TestDeferredPreparer {
            fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
                DefaultScenePreparer.prepare_view(ctx)
            }
            fn evaluate_deferred_entity(
                &self,
                entity: &crosscom::ComRc<crate::comdef::IEntity>,
                _world: &Mat44,
                _camera: &Camera,
                _frustum: &crate::scene::Frustum,
            ) -> Option<DeferredEntityDecision> {
                let order = if entity.name() == "alpha GPU" {
                    (0, 0)
                } else {
                    (0, 1)
                };
                Some(DeferredEntityDecision {
                    visible: self.visible,
                    order,
                    distance_sq: 1.0,
                    sort_token: order.1,
                })
            }
            fn reorder_deferred_pass(&self, _pass: u8, entries: &mut [(f32, u64, usize)]) -> bool {
                if !self.reverse_pass {
                    return false;
                }
                entries.reverse();
                true
            }

            fn main_transparent_order(
                &self,
                _camera: &Camera,
                draws: &mut dyn ExactSizeIterator<Item = crate::rendering::MainTransparentDraw<'_>>,
            ) -> Option<Vec<usize>> {
                let order = self.main_order?;
                assert_eq!(
                    draws
                        .map(|draw| (draw.entity.unwrap().name(), draw.object_index))
                        .collect::<Vec<_>>(),
                    [
                        ("alpha GPU".to_owned(), None),
                        ("second deferred atomic".to_owned(), None),
                    ],
                );
                Some(order.to_vec())
            }
        }

        let culled_preparer = TestDeferredPreparer {
            visible: false,
            reverse_pass: false,
            main_order: None,
        };
        scratch.bucketize_visible(
            &[entity.clone()],
            &camera,
            true,
            None,
            Some(&culled_preparer),
            1.0,
            full_scope,
        );
        assert!(scratch.cutout.is_empty());
        assert!(scratch.transparent_ordered.is_empty());

        let visible_preparer = TestDeferredPreparer {
            visible: true,
            reverse_pass: false,
            main_order: None,
        };
        scratch.bucketize_visible(
            &[entity.clone()],
            &camera,
            true,
            None,
            Some(&visible_preparer),
            1.0,
            full_scope,
        );
        assert_eq!(scratch.transparent_ordered.len(), 2);
        assert_eq!(scratch.transparent_entry_count(), 1);
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[0], &fading));
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[1], &sibling));

        let other_draw = make_object(0.);
        let other = CoreEntity::create("second deferred atomic".into(), true);
        let mut other_component = RenderingComponent::new();
        other_component.push_render_object(RenderObjectHandle::from_vulkan(other_draw.clone()));
        other.set_rendering_component(Some(Rc::new(other_component)));
        other
            .transform()
            .borrow_mut()
            .set_position(&Vec3::new(0., 0., -2.));
        other.update_world_transform(&Transform::new());
        let entities = [entity.clone(), other.clone()];

        scratch.bucketize_visible(
            &entities,
            &camera,
            true,
            None,
            Some(&visible_preparer),
            1.0,
            full_scope,
        );
        assert_eq!(scratch.transparent_ordered.len(), 3);
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[0], &fading));
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[1], &sibling));
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[2], &other_draw));

        let reversed_preparer = TestDeferredPreparer {
            visible: true,
            reverse_pass: true,
            main_order: None,
        };
        scratch.bucketize_visible(
            &entities,
            &camera,
            true,
            None,
            Some(&reversed_preparer),
            1.0,
            full_scope,
        );
        assert_eq!(scratch.transparent_ordered.len(), 3);
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[0], &other_draw));
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[1], &fading));
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[2], &sibling));

        for (main_order, expected) in [
            ([1, 0], [&other_draw, &fading, &sibling]),
            ([1, 1], [&fading, &sibling, &other_draw]),
        ] {
            let preparer = TestDeferredPreparer {
                visible: true,
                reverse_pass: false,
                main_order: Some(main_order),
            };
            scratch.bucketize_visible(
                &entities,
                &camera,
                true,
                None,
                Some(&preparer),
                1.0,
                full_scope,
            );
            assert_eq!(scratch.transparent_ordered.len(), expected.len());
            for (actual, expected) in scratch.transparent_ordered.iter().zip(expected) {
                assert!(Rc::ptr_eq(actual, expected));
            }
        }

        let main_only_preparer = TestDeferredPreparer {
            visible: true,
            reverse_pass: false,
            main_order: Some([1, 0]),
        };
        let _view_colors = scratch.bucketize_auxiliary_view(
            &entities,
            &camera,
            true,
            &main_only_preparer,
            1.0,
            full_scope,
        );
        assert_eq!(scratch.transparent_ordered.len(), 3);
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[0], &fading));
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[1], &sibling));
        assert!(Rc::ptr_eq(&scratch.transparent_ordered[2], &other_draw));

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
                    let pipeline = pipelines.create_pipeline_if_not_exist(material).unwrap();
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
    if program.key() == TEXTURED_NO_LIGHT_PROGRAM.key() {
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

#[derive(serde::Deserialize)]
#[allow(dead_code)]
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
#[allow(dead_code)]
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
    let def = MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM)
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
