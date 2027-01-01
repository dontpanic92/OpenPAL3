use super::super::allocator::DeviceAllocator;
use super::super::{
    adhoc_command_runner::AdhocCommandRunner, device::Device, instance::Instance,
    shader_cache::VulkanShaderCache, texture::VulkanTextureStore,
};
use super::*;
use crate::math::Transform;
use crate::rendering::{
    MaterialDef, RenderObject, RenderObjectHandle, RenderingComponent, SamplerDef,
    TEXTURED_NO_LIGHT_PROGRAM, TextureStore, VertexBuffer, VertexComponents,
};
use std::sync::Arc;

fn model_snapshot(frame: &mut DrawFrame, id: usize) -> Vec<u8> {
    let offset = frame.get_offset(id) as usize;
    let end = offset + std::mem::size_of::<PerInstanceUniformBuffer>();
    frame.models.read_into_vec(end)[offset..end].to_vec()
}

fn shadow_vertex_snapshot(frame: &mut DrawFrame, key: usize) -> Vec<u8> {
    let (buffer, _) = frame
        .objects
        .get_mut(&key)
        .unwrap()
        .shadow_vertices
        .as_mut()
        .unwrap();
    buffer.read_into_vec(12)
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn first_joint_shadow_matches_cpu_depth_for_opaque_and_cutout_casters() {
    use super::super::{
        shadow_map::ShadowMap, swapchain::SwapChain, uniform_buffers::PerFrameUniformBuffer,
    };
    use crate::components::mesh::skinned_mesh::SkinMatrix;
    use crate::rendering::BlendMode;

    let instance = Rc::new(Instance::new(Rc::new(unsafe {
        ash::Entry::load().unwrap()
    })));
    let physical =
        super::super::creation_helpers::get_physical_device(instance.vk_instance()).unwrap();
    let queue = unsafe {
        instance
            .vk_instance()
            .get_physical_device_queue_family_properties(physical)
    }
    .iter()
    .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS))
    .unwrap() as u32;
    let device = Rc::new(Device::new(instance.clone(), physical, queue));
    let allocator = DeviceAllocator::new(device.clone()).unwrap();
    let pool = Rc::new(
        super::super::adhoc_command_runner::OwnedCommandPool::new(device.clone(), queue).unwrap(),
    );
    let runner = Rc::new(AdhocCommandRunner::new_with_owned_pool(
        device.clone(),
        pool,
        device.get_device_queue(queue, 0),
    ));
    let descriptors = Rc::new(
        DescriptorManager::new(device.clone(), &instance, physical, &allocator, &runner).unwrap(),
    );
    let alignment = instance
        .get_physical_device_properties(physical)
        .limits
        .min_uniform_buffer_offset_alignment;
    let manager = Arc::new(DynamicUniformBufferManager::new(alignment));
    let initial_framebuffers = device.live_framebuffers();
    device.fail_framebuffer_creation_after(1);
    let error = ShadowMap::new(device.clone(), &instance, physical, &allocator)
        .err()
        .expect("second shadow framebuffer allocation should fail");
    assert_eq!(
        error.downcast_ref::<vk::Result>(),
        Some(&vk::Result::ERROR_OUT_OF_DEVICE_MEMORY),
    );
    assert_eq!(device.live_framebuffers(), initial_framebuffers);
    let shadow = ShadowMap::new(device.clone(), &instance, physical, &allocator).unwrap();
    assert_eq!(shadow.depth_image().vk_format(), vk::Format::D32_SFLOAT);
    let shaders = VulkanShaderCache::new(device.clone());
    let mut textures = VulkanTextureStore::new();
    let texture = TextureStore::get_or_update("test::first-joint-shadow", || {
        image::RgbaImage::from_raw(2, 1, vec![255, 255, 255, 255, 255, 255, 255, 0])
    });
    let identity = Mat44::new_identity();
    let mut per_frame = PerFrameUniformBuffer::new(&identity, &identity);
    let mut matrices = [identity; 3];
    matrices[0][0][3] = 0.125;
    matrices[2][1][3] = -0.5;
    per_frame.set_shadow(Some((matrices, [10., 20., 30.], [1., 0., 0., 1.])));
    let uniforms = [Buffer::new_dynamic_buffer_with_data(
        &allocator,
        BufferType::Uniform,
        std::slice::from_ref(&per_frame),
    )
    .unwrap()];
    let sets = descriptors
        .allocate_per_frame_descriptor_sets(&uniforms)
        .unwrap();
    const TILE: u32 = 32;
    let capture = |layers: &[u32]| {
        super::super::readback::capture_shadow_depth(
            &allocator,
            &runner,
            shadow.depth_image(),
            TILE,
            layers,
        )
    };
    for layers in [&[][..], &[0, 0], &[2, 0], &[3]] {
        assert!(capture(layers).is_err());
    }
    let read_depth = |frame: &DrawFrame, object: &Rc<VulkanRenderObject>| {
        runner
            .run_commands_one_shot(|device, cb| {
                for (cascade, casters) in [(0, std::slice::from_ref(object)), (2, &[][..])] {
                    SwapChain::record_directional_shadow(
                        device,
                        &shadow,
                        &descriptors,
                        *cb,
                        sets[0],
                        cascade,
                        casters,
                        frame,
                        TILE,
                    )
                    .unwrap();
                }
            })
            .unwrap();
        let depth = capture(&[0, 2]).unwrap();
        let (drawn, clear) = depth.split_at((TILE * TILE * 4) as usize);
        assert_eq!(drawn.len(), clear.len());
        assert!(clear.chunks_exact(4).all(|px| px == 1.0f32.to_ne_bytes()));
        let reread = capture(&[0]).unwrap();
        assert_eq!(reread, drawn);
        reread
    };
    let mut covered = Vec::new();
    for blend in [BlendMode::Opaque, BlendMode::AlphaTest] {
        let def = MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM)
            .blend(blend)
            .params(crate::rendering::MaterialParams {
                shadow_alpha_ref: 0.5,
                ..Default::default()
            })
            .textures_with_samplers(vec![texture.clone()], vec![SamplerDef::default()])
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
        assert_eq!(
            material.shadow_samples_alpha(),
            blend == BlendMode::AlphaTest
        );
        let vertices = VertexBuffer::new_with_data_blob(
            VertexComponents::POSITION | VertexComponents::TEXCOORD,
            [
                [-0.75f32, -0.5, 0.5, 0.25, 0.5],
                [0.5, -0.5, 0.5, 0.75, 0.5],
                [0., 0.75, 0.5, 0.75, 0.5],
            ]
            .into_iter()
            .flatten()
            .flat_map(f32::to_ne_bytes)
            .collect(),
        );
        let object = Rc::new(
            VulkanRenderObject::new(
                vertices.clone(),
                vec![0, 1, 2, 0, 2, 1],
                material,
                true,
                &allocator,
                &runner,
                &manager,
                &descriptors,
            )
            .unwrap(),
        );
        let entity = crate::scene::CoreEntity::create("first-joint shadow".into(), true);
        let mut rendering = RenderingComponent::new();
        rendering.push_render_object(RenderObjectHandle::from_vulkan(object.clone()));
        entity.set_rendering_component(Some(Rc::new(rendering)));
        let mut first = identity;
        first[0][3] = 0.25;
        first[2][3] = -0.125;
        let mut second = identity;
        second[3][3] = 2.;
        let palette = Rc::new(vec![SkinMatrix::new(first), SkinMatrix::new(second)]);
        let ids = [[0, 1, 0, 0], [9, 0, 0, 0], [1, 0, 0, 0]];
        let cpu_pose = |mut vb: std::cell::RefMut<'_, VertexBuffer>| {
            for (index, id) in ids.iter().enumerate() {
                let source = vertices.position(index).unwrap();
                let p = palette
                    .get(id[0])
                    .map_or(*source, |joint| joint.position(source));
                vb.set_component(index, VertexComponents::POSITION, |v: &mut Vec3| *v = p);
            }
        };
        object.update_shadow_vertices(&cpu_pose);
        let mut cpu = DrawFrame::new(&allocator, &descriptors, &manager);
        cpu.prepare(std::slice::from_ref(&entity));
        assert!(object.set_first_joint_shadow(&vertices, &ids, &palette, ([-1.; 3], [1.; 3])));
        let mut gpu = DrawFrame::new(&allocator, &descriptors, &manager);
        gpu.prepare(std::slice::from_ref(&entity));
        assert!(gpu.first_joint_shadow(&object).is_some());
        let expected = read_depth(&cpu, &object);
        covered.push(
            expected
                .chunks_exact(4)
                .filter(|z| *z != 1f32.to_ne_bytes())
                .count(),
        );
        assert_eq!(read_depth(&gpu, &object), expected);

        first[2][3] = 0.25;
        let next_palette = Rc::new(vec![SkinMatrix::new(first), SkinMatrix::new(second)]);
        assert!(object.set_first_joint_shadow(&vertices, &ids, &next_palette, ([-1.; 3], [1.; 3])));
        cpu.prepare(std::slice::from_ref(&entity));
        assert_ne!(read_depth(&cpu, &object), expected);
        assert_eq!(read_depth(&gpu, &object), expected);

        object.update_shadow_vertices(&cpu_pose);
        cpu.prepare(&[entity]);
        assert!(cpu.first_joint_shadow(&object).is_none());
        assert_eq!(read_depth(&cpu, &object), expected);
    }
    assert!(covered[1] > 0 && covered[1] < covered[0], "{covered:?}");
}

#[test]
#[ignore = "requires a working Vulkan loader and ICD"]
fn frame_snapshots_isolate_vertices_models_materials_and_keep_draws_alive() {
    let entry = Rc::new(unsafe { ash::Entry::load().unwrap() });
    let instance = Rc::new(Instance::new(entry));
    let physical_device =
        super::super::creation_helpers::get_physical_device(instance.vk_instance()).unwrap();
    let queue_family = unsafe {
        instance
            .vk_instance()
            .get_physical_device_queue_family_properties(physical_device)
    }
    .iter()
    .position(|q| q.queue_flags.contains(vk::QueueFlags::GRAPHICS))
    .unwrap() as u32;
    let device = Rc::new(Device::new(instance.clone(), physical_device, queue_family));
    let allocator = DeviceAllocator::new(device.clone()).unwrap();
    let command_pool = device
        .create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(queue_family))
        .unwrap();
    let runner = Rc::new(AdhocCommandRunner::new(
        device.clone(),
        command_pool,
        device.get_device_queue(queue_family, 0),
    ));
    {
        let descriptors = Rc::new(
            DescriptorManager::new(
                device.clone(),
                &instance,
                physical_device,
                &allocator,
                &runner,
            )
            .unwrap(),
        );
        let alignment = instance
            .get_physical_device_properties(physical_device)
            .limits
            .min_uniform_buffer_offset_alignment;
        let manager = Arc::new(DynamicUniformBufferManager::new(alignment));
        let reserved = (0..80)
            .map(|_| manager.allocate_buffer())
            .collect::<Vec<_>>();
        let mut frames = [
            DrawFrame::new(&allocator, &descriptors, &manager),
            DrawFrame::new(&allocator, &descriptors, &manager),
        ];
        let texture = TextureStore::get_or_update_opaque("test::frame-snapshot-texture", || {
            Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
        });
        let def = MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM)
            .blend(crate::rendering::BlendMode::Opaque)
            .textures_with_samplers(vec![texture], vec![SamplerDef::default()])
            .build();
        let shaders = VulkanShaderCache::new(device.clone());
        let material = Rc::new(VulkanMaterial::new(
            &def,
            &device,
            &allocator,
            &runner,
            &mut VulkanTextureStore::new(),
            &shaders,
            &descriptors,
        ));
        let object = Rc::new(
            VulkanRenderObject::new(
                VertexBuffer::new(VertexComponents::POSITION, 1),
                vec![0],
                material.clone(),
                true,
                &allocator,
                &runner,
                &manager,
                &descriptors,
            )
            .unwrap(),
        );
        let weak = Rc::downgrade(&object);
        let entity = crate::scene::CoreEntity::create("frame snapshot".into(), true);
        let mut component = RenderingComponent::new();
        component.push_render_object(RenderObjectHandle::from_vulkan(object.clone()));
        entity.set_rendering_component(Some(Rc::new(component)));
        frames[0].prepare(&[entity.clone()]);
        assert_eq!(
            frames[0].shadow_vertex_buffer(&object),
            frames[0].vertex_buffer(&object),
        );
        let shadow = [(
            object.clone(),
            PerInstanceUniformBuffer::_new(&Mat44::new_identity()),
        )];
        let preparer = crate::rendering::DefaultScenePreparer;
        frames[1]
            .prepare_visible_with_quads(&[], &shadow, &[], &[], &preparer)
            .unwrap();
        assert_eq!(
            frames[1].shadow_vertex_buffer(&object),
            frames[1].vertex_buffer(&object),
        );
        assert!(frames[1].materials.is_empty());
        frames[1]
            .prepare_visible_with_quads(&[], &[], &[], &[], &preparer)
            .unwrap();
        object.update_shadow_vertices(&|mut vertices| {
            vertices.set_component(0, VertexComponents::POSITION, |v: &mut Vec3| v.x = 3.);
        });
        frames[1]
            .prepare_visible_with_quads(&[], &shadow, &[], &[], &preparer)
            .unwrap();
        let object_key = Rc::as_ptr(&object) as usize;
        assert!(frames[1].objects[&object_key].vertices.is_none());
        assert_eq!(
            &shadow_vertex_snapshot(&mut frames[1], object_key)[..4],
            &3f32.to_ne_bytes()
        );
        assert!(frames[1].materials.is_empty());
        drop(shadow);
        frames[0].prepare(&[entity.clone()]);
        assert_ne!(
            frames[0].shadow_vertex_buffer(&object),
            frames[0].vertex_buffer(&object),
        );
        let material_key = Rc::as_ptr(&material) as usize;
        let old_vertices = frames[0]
            .objects
            .get_mut(&object_key)
            .unwrap()
            .vertices
            .as_mut()
            .unwrap()
            .read_into_vec(12);
        assert!(
            frames[0].models.element_count() as usize > object.shadow_dub_index(),
            "grow before writing high model IDs"
        );
        let old_models = model_snapshot(&mut frames[0], object.dub_index());
        let old_shadow = model_snapshot(&mut frames[0], object.shadow_dub_index());
        let old_material = frames[0]
            .materials
            .get_mut(&material_key)
            .unwrap()
            .buffer
            .read_into_vec(std::mem::size_of::<MaterialParamsGpu>());
        object.update_vertices(&|mut vertices| {
            vertices.set_vertex_blob(0, |bytes| bytes[0..4].copy_from_slice(&7f32.to_ne_bytes()))
        });
        object.update_shadow_vertices(&|mut vertices| {
            vertices.set_component(0, VertexComponents::POSITION, |v: &mut Vec3| v.x = 11.);
        });
        material.update_uv_xform([2., 3.], [0.25, 0.5]);
        let mut matrix = Mat44::new_identity();
        matrix[0][3] = 5.;
        let mut transform = Transform::new();
        transform.set_matrix(matrix);
        entity.update_world_transform(&transform);
        use crate::{components::billboard::TreeWind, math::Vec3};
        let crown = Vec3::new(0.6, 0.8, 0.0);
        let wind = |direction| {
            Some(TreeWind {
                root: Vec3::new(3., 4., 5.),
                anchor_extent: 12.,
                direction,
            })
        };
        frames[1]
            .prepare_visible_with_quads(
                &[(
                    object.clone(),
                    PerInstanceUniformBuffer::with_crown(&matrix, crown, false)
                        .with_tree_wind(wind(Vec3::new(0.01, 0., 0.))),
                )],
                &[(
                    object.clone(),
                    PerInstanceUniformBuffer::_new(&matrix)
                        .with_tree_wind(wind(Vec3::new(0., 0., 0.02))),
                )],
                &[],
                &[],
                &crate::rendering::DefaultScenePreparer,
            )
            .unwrap();
        assert_eq!(
            &shadow_vertex_snapshot(&mut frames[0], object_key)[..4],
            &3f32.to_ne_bytes()
        );
        assert_eq!(
            &shadow_vertex_snapshot(&mut frames[1], object_key)[..4],
            &11f32.to_ne_bytes()
        );
        assert_eq!(
            object.shadow_local_aabb(),
            Some(Some(([11., 0., 0.], [11., 0., 0.]))),
        );
        assert_eq!(
            frames[0]
                .objects
                .get_mut(&object_key)
                .unwrap()
                .vertices
                .as_mut()
                .unwrap()
                .read_into_vec(12),
            old_vertices
        );
        assert_eq!(
            model_snapshot(&mut frames[0], object.dub_index()),
            old_models
        );
        assert_eq!(
            model_snapshot(&mut frames[0], object.shadow_dub_index()),
            old_shadow
        );
        assert_eq!(
            frames[0]
                .materials
                .get_mut(&material_key)
                .unwrap()
                .buffer
                .read_into_vec(old_material.len()),
            old_material
        );
        assert_ne!(
            frames[1]
                .objects
                .get_mut(&object_key)
                .unwrap()
                .vertices
                .as_mut()
                .unwrap()
                .read_into_vec(12),
            old_vertices
        );
        let model = model_snapshot(&mut frames[1], object.dub_index());
        assert_ne!(model, old_models);
        let crown_offset = std::mem::size_of::<Mat44>() + 8 * 16;
        assert_eq!(
            &model[crown_offset..crown_offset + 3 * 16],
            &[0.6f32, 0.8, 0., 0., 3., 4., 5., 12., 0.01, 0., 0., 1.]
                .map(f32::to_ne_bytes)
                .concat(),
        );
        let shadow = model_snapshot(&mut frames[1], object.shadow_dub_index());
        assert_eq!(
            &shadow[crown_offset + 16..crown_offset + 3 * 16],
            &[3., 4., 5., 12., 0., 0., 0.02, 1.]
                .map(f32::to_ne_bytes)
                .concat(),
        );
        assert_ne!(
            frames[1]
                .materials
                .get_mut(&material_key)
                .unwrap()
                .buffer
                .read_into_vec(old_material.len()),
            old_material
        );
        let vertex_handle = frames[0].vertex_buffer(&object);
        let shadow_handle = frames[0].shadow_vertex_buffer(&object);
        frames[0].prepare(&[entity.clone()]);
        assert_eq!(
            frames[0].vertex_buffer(&object),
            vertex_handle,
            "reuse allocation when updating a retired frame"
        );
        assert_eq!(frames[0].shadow_vertex_buffer(&object), shadow_handle);
        assert_eq!(
            &shadow_vertex_snapshot(&mut frames[0], object_key)[..4],
            &11f32.to_ne_bytes()
        );
        assert_eq!(
            frames[0]
                .objects
                .get_mut(&object_key)
                .unwrap()
                .vertices
                .as_mut()
                .unwrap()
                .read_into_vec(12),
            frames[1]
                .objects
                .get_mut(&object_key)
                .unwrap()
                .vertices
                .as_mut()
                .unwrap()
                .read_into_vec(12)
        );
        let clip_def = MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM)
            .params(crate::rendering::MaterialParams {
                tint: [0.2, 0.4, 0.6, 1.],
                ..Default::default()
            })
            .build();
        let clip_material = Rc::new(VulkanMaterial::new(
            &clip_def,
            &device,
            &allocator,
            &runner,
            &mut VulkanTextureStore::new(),
            &shaders,
            &descriptors,
        ));
        let make_object = |dynamic| {
            Rc::new(
                VulkanRenderObject::new(
                    VertexBuffer::new(VertexComponents::POSITION, 1),
                    vec![0],
                    clip_material.clone(),
                    dynamic,
                    &allocator,
                    &runner,
                    &manager,
                    &descriptors,
                )
                .unwrap(),
            )
        };
        let clipped = make_object(true);
        let sibling = make_object(true);
        assert!(clipped.set_camera_clip(Some(([10., 20., 30.], 1200.))));
        let base_params = clip_material.params();
        let mut world = Transform::new();
        world
            .scale_local(&crate::math::Vec3::new(2., 3., 4.))
            .rotate_axis_angle(&crate::math::Vec3::UP, std::f32::consts::FRAC_PI_2)
            .set_position(&crate::math::Vec3::new(100., 200., 300.));
        let center = crate::math::Vec3::new(220., 260., 280.);
        let camera_at = |distance| crate::math::Vec3::new(center.x, center.y + distance, center.z);
        clipped.update_camera_clip(world.matrix(), &camera_at(1175.));
        assert!(!clipped.camera_clipped());
        assert_eq!(
            clipped.material().key().blend,
            crate::rendering::BlendMode::AlphaBlend
        );
        assert_eq!(
            clipped.material().key().depth,
            crate::rendering::DepthMode::TestOnly
        );
        assert_eq!(clipped.material().params().tint, [127. / 255.; 4]);
        assert_eq!(sibling.material().params(), base_params);
        assert!(Rc::ptr_eq(sibling.material_rc(), &clip_material));
        let clip_entity = crate::scene::CoreEntity::create("camera clip snapshot".into(), true);
        let mut component = RenderingComponent::new();
        component.push_render_object(RenderObjectHandle::from_vulkan(clipped.clone()));
        clip_entity.set_rendering_component(Some(Rc::new(component)));
        frames[0].prepare(&[clip_entity.clone()]);
        let faded_key = Rc::as_ptr(clipped.material_rc()) as usize;
        let faded_snapshot = frames[0]
            .materials
            .get_mut(&faded_key)
            .unwrap()
            .buffer
            .read_into_vec(std::mem::size_of::<MaterialParamsGpu>());
        clipped.update_camera_clip(world.matrix(), &camera_at(1200.));
        assert!(!clipped.camera_clipped());
        assert_eq!(clipped.material().params().tint, [0.; 4]);
        clipped.update_camera_clip(world.matrix(), &camera_at(1201.));
        assert!(clipped.camera_clipped());
        frames[1].prepare(&[clip_entity.clone()]);
        assert_eq!(
            frames[0]
                .materials
                .get_mut(&faded_key)
                .unwrap()
                .buffer
                .read_into_vec(faded_snapshot.len()),
            faded_snapshot
        );
        clipped.update_camera_clip(world.matrix(), &camera_at(1150.));
        assert!(!clipped.camera_clipped());
        assert_eq!(clipped.material().params().tint, [1.; 4]);
        assert_eq!(clipped.material().key(), clip_material.key());
        assert_eq!(clip_material.params(), base_params);
        clipped.update_camera_clip(world.matrix(), &camera_at(1250.));
        assert!(clipped.camera_clipped());
        // Live cutoff update (e.g. PAL4 System Setting 1200 <-> 1800) updates the active threshold.
        assert!(clipped.set_camera_clip(Some(([10., 20., 30.], 1800.))));
        clipped.update_camera_clip(world.matrix(), &camera_at(1500.));
        assert!(!clipped.camera_clipped());
        assert!(clipped.set_camera_clip(Some(([10., 20., 30.], 1200.))));
        clipped.update_camera_clip(world.matrix(), &camera_at(1500.));
        assert!(clipped.camera_clipped());

        let mut scratch = super::super::culling::FrameScratch::new();
        let scene = crate::scene::CoreScene::create();
        use crate::comdef::ISceneExt;
        let mut bucketize = |distance: f32, enabled| {
            scene.set_camera_distance_opt_enabled(enabled);
            scene
                .camera_mut()
                .transform_mut()
                .set_position(&crate::math::Vec3::new(10., 20., 30. + distance))
                .look_at(&crate::math::Vec3::new(0., 0., 0.));
            scratch.bucketize_visible(
                std::slice::from_ref(&clip_entity),
                &scene.camera(),
                scene.camera_distance_opt_enabled(),
                None,
                None,
                1.0,
                crate::scene::WaterReflectionScope::Full,
            );
            scratch
                .visible_for_prepare
                .iter()
                .any(|(object, _)| Rc::ptr_eq(object, &clipped))
        };
        assert!(bucketize(1175., true));
        assert_eq!(clipped.material().params().tint, [127. / 255.; 4]);
        assert!(!bucketize(1201., true));
        assert!(bucketize(1201., false), "bypass a previous distance cull");
        assert_eq!(clipped.material().params().tint, [127. / 255.; 4]);
        assert!(bucketize(1100., false), "draw without refreshing the tint");
        assert_eq!(clipped.material().params().tint, [127. / 255.; 4]);
        assert!(!bucketize(1201., true));
        assert!(bucketize(1100., true));
        assert_eq!(clipped.material().params().tint, [1.; 4]);

        assert!(clipped.set_camera_clip(None));
        assert!(!clipped.camera_clipped());
        assert!(Rc::ptr_eq(clipped.material_rc(), &clip_material));

        let shared_clip = |distance| crate::rendering::SharedColorCameraClip {
            center: [10., 20., 30.],
            distance,
            policy: crate::rendering::SharedColorClipPolicy {
                initial_latch: true,
                reset_color: [255; 4],
                evaluate: |world, eye, center, cutoff, latch| {
                    use crate::rendering::SharedColorClipDecision;
                    let remaining = cutoff - (eye.z - (world[2][3] + center[2])).abs();
                    SharedColorClipDecision {
                        latch: remaining > 50.,
                        color: if remaining > 50. {
                            (!latch).then_some([255; 4])
                        } else {
                            (remaining >= 0.).then_some([128; 4])
                        },
                        culled: remaining < 0.,
                    }
                },
                depth: |_, _| None,
            },
        };
        assert!(clipped.set_camera_clip_shared_color(Some(shared_clip(1200.))));
        assert_eq!(clipped.material().params().tint, [1.; 4]);
        assert!(clipped.set_color_override(Some([191; 4])));
        assert!(bucketize(1100., true));
        assert_eq!(clipped.material().params().tint, [191. / 255.; 4]);
        scene
            .camera_mut()
            .transform_mut()
            .set_position(&crate::math::Vec3::new(10., 20., 30. + 1175.))
            .look_at(&crate::math::Vec3::new(0., 0., 0.));
        let mut auxiliary = super::super::culling::FrameScratch::new();
        {
            let _view_colors = auxiliary.bucketize_auxiliary_view(
                std::slice::from_ref(&clip_entity),
                &scene.camera(),
                true,
                &crate::rendering::DefaultScenePreparer,
                1.,
                crate::scene::WaterReflectionScope::Full,
            );
            assert!(
                auxiliary
                    .visible_for_prepare
                    .iter()
                    .any(|(object, _)| Rc::ptr_eq(object, &clipped))
            );
            assert_eq!(clipped.material().params().tint, [128. / 255.; 4]);
        }
        assert_eq!(clipped.material().params().tint, [191. / 255.; 4]);
        assert!(bucketize(1100., true));
        assert_eq!(clipped.material().params().tint, [191. / 255.; 4]);
        assert!(bucketize(1175., true));
        assert_eq!(clipped.material().params().tint, [128. / 255.; 4]);
        assert!(clipped.set_color_override(Some([255, 255, 255, 128])));
        assert!(bucketize(1175., false));
        assert_eq!(clipped.material().params().tint, [1., 1., 1., 128. / 255.]);
        assert!(!bucketize(1201., true));
        assert_eq!(clipped.material().params().tint, [1., 1., 1., 128. / 255.]);
        assert!(bucketize(1100., true));
        assert_eq!(clipped.material().params().tint, [1.; 4]);
        assert!(clipped.set_color_override(Some([64; 4])));
        assert!(clipped.set_camera_clip_shared_color(Some(shared_clip(1800.))));
        assert!(bucketize(1500., true));
        assert_eq!(clipped.material().params().tint, [64. / 255.; 4]);
        assert!(clipped.set_camera_clip_shared_color(None));
        assert_eq!(clipped.material().params().tint, [1.; 4]);
        assert!(clipped.set_color_override(Some([32; 4])));
        assert!(clipped.set_camera_clip_shared_color(Some(shared_clip(1200.))));
        assert!(bucketize(1100., true));
        assert_eq!(clipped.material().params().tint, [1.; 4]);

        assert!(clipped.set_camera_clip_shared_color(None));
        assert!(clipped.set_camera_clip(Some(([10., 20., 30.], 1200.))));
        let identity = Transform::new();
        let diagonal_cutoff = crate::math::Vec3::new(10. - 20.942_888, 20. - 1199.817_3, 30.);
        clipped.update_camera_clip(identity.matrix(), &diagonal_cutoff);
        assert!(!clipped.camera_clipped());
        assert_eq!(sibling.material().params(), base_params);

        use crate::comdef::IEntity;
        use crate::rendering::{
            DefaultScenePreparer, PreparedView, ScenePrepareContext, ScenePreparer,
        };
        use crate::{
            rendering::vulkan::culling::{CullSource, FrameScratch},
            scene::{CoreEntity, CoreScene, Frustum},
        };
        use crosscom::ComRc;
        struct DeferredVisits(std::cell::Cell<usize>);
        struct RejectInMirror;
        struct ReflectionSourceVeto;
        struct RejectInMain;
        fn main_gate(entity: &ComRc<IEntity>, _: &Frustum) -> bool {
            entity
                .inner::<CoreEntity>()
                .user_data::<RejectInMain>()
                .is_none()
        }
        struct StaticPropPreparer;
        impl ScenePreparer for StaticPropPreparer {
            fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
                DefaultScenePreparer.prepare_view(ctx)
            }

            fn static_world_tag(&self) -> Option<&'static str> {
                Some("test.static_prop")
            }

            fn rigid_producer_filter(&self) -> Option<fn(&CoreEntity) -> bool> {
                Some(|entity| entity.user_data::<DeferredVisits>().is_none())
            }

            fn main_entity_gate(&self) -> Option<fn(&ComRc<IEntity>, &Frustum) -> bool> {
                Some(main_gate)
            }

            fn reflection_entity_gate(&self) -> Option<fn(&ComRc<IEntity>, &Frustum) -> bool> {
                Some(|entity, _| {
                    entity
                        .inner::<CoreEntity>()
                        .user_data::<RejectInMirror>()
                        .is_none()
                })
            }

            fn planar_reflection_source_gate(&self) -> Option<fn(&CoreEntity) -> bool> {
                Some(|entity| entity.user_data::<ReflectionSourceVeto>().is_none())
            }

            fn evaluate_deferred_entity(
                &self,
                entity: &crosscom::ComRc<crate::comdef::IEntity>,
                _world: &crate::math::Mat44,
                _camera: &crate::scene::Camera,
                _frustum: &crate::scene::Frustum,
            ) -> Option<crate::rendering::DeferredEntityDecision> {
                if let Some(visits) = entity.inner::<CoreEntity>().user_data::<DeferredVisits>() {
                    visits.0.set(visits.0.get() + 1);
                }
                None
            }

            fn water_reflection_camera_policy(
                &self,
                water_y: f32,
                is_harbor: bool,
                far_scale: f32,
                scope: crate::scene::WaterReflectionScope,
            ) -> crate::rendering::WaterReflectionCameraPolicy {
                crate::rendering::WaterReflectionCameraPolicy {
                    cull_reflection_only: true,
                    ..DefaultScenePreparer
                        .water_reflection_camera_policy(water_y, is_harbor, far_scale, scope)
                }
            }

            fn planar_reflection_height(&self, surface_y: f32) -> f32 {
                surface_y.trunc()
            }
        }

        let rigid = make_object(false);
        let prop = crate::scene::CoreEntity::create("rigid index test".into(), true);
        prop.add_tag("test.static_prop");
        let mut component = RenderingComponent::new();
        component.push_render_object(RenderObjectHandle::from_vulkan(rigid.clone()));
        prop.set_rendering_component(Some(Rc::new(component)));
        let mut camera = crate::scene::Camera::new();
        camera.set_orthographic(2.);
        camera.set_clip_planes(0.1, 10.);
        let volume = super::super::shadow_map::CascadeVolume {
            view: crate::math::Mat44::new_identity(),
            radius: 10.,
            near: 0.1,
            far: 10.,
        };
        for (x, visible) in [(5., false), (0., true)] {
            prop.transform()
                .borrow_mut()
                .set_position(&crate::math::Vec3::new(x, 0., -2.));
            prop.update_world_transform(&Transform::new());
            scratch.bucketize_visible(
                std::slice::from_ref(&prop),
                &camera,
                false,
                Some(crate::math::Vec3::new(0., -1., -1.)),
                Some(&StaticPropPreparer),
                1.0,
                crate::scene::WaterReflectionScope::Full,
            );
            assert_eq!(scratch.cutout.len(), usize::from(visible));
            scratch.cull_shadow_casters(&[volume]);
            assert_eq!(scratch.shadow_casters[0].len(), 1);
            assert!(Rc::ptr_eq(&scratch.shadow_casters[0][0], &rigid));
        }

        let shadow_volumes = [
            super::super::shadow_map::CascadeVolume {
                radius: 2.,
                ..volume
            },
            volume,
        ];
        let scene = CoreScene::create();
        scene.add_entity(CoreEntity::create("transform only".into(), true));
        scene.add_entity(prop.clone());
        let scene_core = scene.inner::<CoreScene>();
        scratch.rigid_group_admission = true;
        for early in [false, true] {
            scratch.early_shadow_admission = early;
            for (x, expected) in [(5., 1), (20., 0)] {
                prop.transform()
                    .borrow_mut()
                    .set_position(&crate::math::Vec3::new(x, 0., -2.));
                prop.update_world_transform(&Transform::new());
                scratch.bucketize_with_skin_culling(
                    crate::rendering::vulkan::culling::CullSource::Visible(std::slice::from_ref(
                        &prop,
                    )),
                    &camera,
                    false,
                    Some(crate::math::Vec3::new(0., -1., -1.)),
                    None,
                    1.0,
                    crate::scene::WaterReflectionScope::Full,
                    Some(&shadow_volumes),
                );
                assert!(scratch.cutout.is_empty());
                scratch.cull_shadow_casters(&shadow_volumes);
                assert!(scratch.shadow_casters[0].is_empty());
                assert_eq!(scratch.shadow_casters[1].len(), expected);
                assert_eq!(scratch.shadow_for_prepare.len(), expected);
                if expected != 0 {
                    assert!(Rc::ptr_eq(&scratch.shadow_casters[1][0], &rigid));
                }
            }
        }

        scratch.rigid_group_admission = false;
        scratch.early_shadow_admission = false;
        scratch.producer_admission = true;
        let roster = scene_core.visible_render_roster();
        let visits = Rc::new(DeferredVisits(std::cell::Cell::new(0)));
        for (x, main, shadow, deferred) in [
            (20., false, false, false),
            (5., false, true, false),
            (0., true, true, false),
            (20., false, false, false),
            (20., false, false, true),
        ] {
            if deferred {
                let core = prop.inner::<CoreEntity>();
                core.set_user_data(Some(visits.clone()));
                core.invalidate_render_bounds();
            }
            prop.transform()
                .borrow_mut()
                .set_position(&crate::math::Vec3::new(x, 0., -2.));
            prop.update_world_transform(&Transform::new());
            scratch.bucketize_with_skin_culling(
                CullSource::Roster(&roster),
                &camera,
                false,
                Some(crate::math::Vec3::new(0., -1., -1.)),
                Some(&StaticPropPreparer),
                1.0,
                crate::scene::WaterReflectionScope::Full,
                Some(&shadow_volumes),
            );
            assert_eq!(scratch.cutout.len(), usize::from(main));
            assert_eq!(
                scratch.pending_shadow_candidates(),
                usize::from(shadow || deferred),
                "only the producer tree can prevent staging this caster at x={x}",
            );
            scratch.cull_shadow_casters(&shadow_volumes);
            assert_eq!(scratch.shadow_casters[1].len(), usize::from(shadow));
        }
        assert_eq!(
            visits.0.get(),
            1,
            "out-of-view deferred callback was skipped"
        );
        prop.inner::<CoreEntity>()
            .set_user_data::<DeferredVisits>(None);
        prop.inner::<CoreEntity>().invalidate_render_bounds();

        prop.transform()
            .borrow_mut()
            .set_position(&crate::math::Vec3::new(0., 0., -2.));
        prop.update_world_transform(&Transform::new());
        let mut shifted = volume;
        shifted.view[0][3] = 100.;
        for indexed in [false, true] {
            scratch.producer_admission = indexed;
            scratch.bucketize_with_skin_culling(
                CullSource::Roster(&roster),
                &camera,
                false,
                Some(crate::math::Vec3::new(0., -1., -1.)),
                Some(&StaticPropPreparer),
                1.0,
                crate::scene::WaterReflectionScope::Full,
                Some(std::slice::from_ref(&shifted)),
            );
            assert_eq!(scratch.cutout.len(), 1);
            assert_eq!(scratch.pending_shadow_candidates(), usize::from(!indexed));
            scratch.cull_shadow_casters(&[shifted]);
            assert!(scratch.shadow_casters[0].is_empty());
        }

        static WATER: crate::rendering::ProgramDesc = crate::rendering::ProgramDesc {
            id: "test.mirror_water",
            surface_role: crate::rendering::SurfaceRole::Water,
            ..TEXTURED_NO_LIGHT_PROGRAM
        };
        let water_material = Rc::new(VulkanMaterial::new(
            &MaterialDef::builder(&WATER)
                .blend(crate::rendering::BlendMode::AlphaBlend)
                .build(),
            &device,
            &allocator,
            &runner,
            &mut VulkanTextureStore::new(),
            &shaders,
            &descriptors,
        ));
        let water_object = Rc::new(
            VulkanRenderObject::new(
                VertexBuffer::new(VertexComponents::POSITION, 1),
                vec![0],
                water_material,
                false,
                &allocator,
                &runner,
                &manager,
                &descriptors,
            )
            .unwrap(),
        );
        let water = crate::scene::CoreEntity::create("water".into(), true);
        let mut component = RenderingComponent::new();
        component.push_render_object(RenderObjectHandle::from_vulkan(water_object));
        water.set_rendering_component(Some(Rc::new(component)));
        scene.add_entity(water.clone());
        let roster = scene_core.visible_render_roster();
        camera
            .transform_mut()
            .set_position(&crate::math::Vec3::new(0., 0.75, 0.));
        for (water_x, x, water_visible, reflected) in [
            (5., 0., false, false),
            (0., 0., true, true),
            (0., 5., true, false),
        ] {
            water
                .transform()
                .borrow_mut()
                .set_position(&crate::math::Vec3::new(water_x, 0.125, -3.));
            water.update_world_transform(&Transform::new());
            prop.transform()
                .borrow_mut()
                .set_position(&crate::math::Vec3::new(x, -1.25, -2.));
            prop.update_world_transform(&Transform::new());
            scratch.bucketize_with_skin_culling(
                CullSource::Roster(&roster),
                &camera,
                false,
                None,
                Some(&StaticPropPreparer),
                1.0,
                crate::scene::WaterReflectionScope::Full,
                None,
            );
            assert_eq!(scratch.primary_water, water_visible.then_some((0., false)));
            if !water_visible {
                assert_eq!(scratch.pending_reflection_candidates(), 0);
            }
            assert!(scratch.cutout.is_empty());
            assert!(scratch.reflection_only.is_empty());
            assert_eq!(scratch.reflection_cutout.len(), usize::from(reflected));
            if reflected {
                assert!(Rc::ptr_eq(&scratch.reflection_cutout[0], &rigid));
                let (_, instance) = scratch
                    .visible_for_prepare
                    .iter()
                    .find(|(object, _)| Rc::ptr_eq(object, &rigid))
                    .unwrap();
                assert_eq!(
                    instance.model().floats(),
                    prop.world_transform().matrix().floats()
                );
            }
        }
        scratch.producer_admission = false;
        for (height, main_visible) in [(-1.25, false), (0., true)] {
            prop.transform()
                .borrow_mut()
                .set_position(&crate::math::Vec3::new(0., height, -2.));
            prop.update_world_transform(&Transform::new());
            for (reject, veto) in [(false, false), (true, false), (false, true)] {
                prop.inner::<CoreEntity>()
                    .set_user_data(reject.then(|| Rc::new(RejectInMirror)));
                prop.inner::<CoreEntity>()
                    .set_user_data(veto.then(|| Rc::new(ReflectionSourceVeto)));
                scratch.bucketize_with_skin_culling(
                    CullSource::Roster(&roster),
                    &camera,
                    false,
                    Some(crate::math::Vec3::new(0., -1., -1.)),
                    Some(&StaticPropPreparer),
                    1.,
                    crate::scene::WaterReflectionScope::Full,
                    Some(std::slice::from_ref(&volume)),
                );
                scratch.cull_shadow_casters(std::slice::from_ref(&volume));
                assert_eq!(scratch.cutout.len(), usize::from(main_visible));
                assert_eq!(
                    scratch.reflection_cutout.len(),
                    usize::from(!reject && !veto)
                );
                assert_eq!(scratch.shadow_casters[0].len(), 1);
            }
        }
        prop.inner::<CoreEntity>()
            .set_user_data::<RejectInMirror>(None);
        prop.inner::<CoreEntity>()
            .set_user_data::<ReflectionSourceVeto>(None);
        prop.inner::<CoreEntity>()
            .set_user_data(Some(Rc::new(RejectInMain)));
        scratch.bucketize_with_skin_culling(
            CullSource::Roster(&roster),
            &camera,
            false,
            Some(crate::math::Vec3::new(0., -1., -1.)),
            Some(&StaticPropPreparer),
            1.,
            crate::scene::WaterReflectionScope::Full,
            Some(std::slice::from_ref(&volume)),
        );
        scratch.cull_shadow_casters(std::slice::from_ref(&volume));
        assert!(scratch.cutout.is_empty());
        assert_eq!(scratch.reflection_cutout.len(), 1);
        assert_eq!(scratch.shadow_casters[0].len(), 1);

        struct MainReusePreparer;
        impl ScenePreparer for MainReusePreparer {
            fn prepare_view(&self, ctx: &ScenePrepareContext<'_>) -> PreparedView {
                DefaultScenePreparer.prepare_view(ctx)
            }

            fn main_entity_gate(&self) -> Option<fn(&ComRc<IEntity>, &Frustum) -> bool> {
                Some(main_gate)
            }
        }
        scratch.bucketize_visible(
            &[water.clone(), prop.clone()],
            &camera,
            false,
            None,
            Some(&MainReusePreparer),
            1.,
            crate::scene::WaterReflectionScope::Full,
        );
        assert_eq!(scratch.cutout.len(), 1);
        assert_eq!(scratch.reflection_cutout.len(), 1);
        let previous_early_shadow_admission = scratch.early_shadow_admission;
        for early in [false, true] {
            scratch.early_shadow_admission = early;
            scratch.bucketize_with_skin_culling(
                CullSource::Visible(std::slice::from_ref(&prop)),
                &camera,
                false,
                Some(crate::math::Vec3::new(0., -1., -1.)),
                Some(&MainReusePreparer),
                1.,
                crate::scene::WaterReflectionScope::Full,
                Some(std::slice::from_ref(&volume)),
            );
            scratch.cull_shadow_casters(std::slice::from_ref(&volume));
            assert_eq!(scratch.shadow_casters[0].len(), 1);
        }
        scratch.early_shadow_admission = previous_early_shadow_admission;
        prop.inner::<CoreEntity>()
            .set_user_data::<RejectInMain>(None);
        let mirror_source = |entities: &[crosscom::ComRc<crate::comdef::IEntity>]| {
            CullSource::Visible(entities).capture_draw_sources(std::iter::once(&rigid))
        };
        let captured = mirror_source(std::slice::from_ref(&prop));
        let (owner, index) = captured[0].as_ref().unwrap();
        assert_eq!(owner.ptr_value(), prop.ptr_value());
        assert_eq!(*index, 0);
        let alias = CoreEntity::create("shared mirror geometry".into(), true);
        alias.set_rendering_component(prop.get_rendering_component());
        assert!(mirror_source(&[prop.clone(), alias])[0].is_none());
        let parent = CoreEntity::create("roster parent".into(), true);
        let sibling = CoreEntity::create("roster sibling".into(), true);
        let sibling_draw = make_object(false);
        let mut component = RenderingComponent::new();
        component.push_render_object(RenderObjectHandle::from_vulkan(sibling_draw));
        let component = Rc::new(component);
        sibling.set_rendering_component(Some(component.clone()));
        parent.attach(sibling.clone());
        scene.add_entity(parent.clone());
        for entity in [&prop, &sibling] {
            entity
                .transform()
                .borrow_mut()
                .set_position(&crate::math::Vec3::new(0., 0., -2.));
            entity.update_world_transform(&Transform::new());
        }
        let mut indexed = FrameScratch::new();
        indexed.producer_admission = true;
        indexed.rigid_group_admission = false;
        indexed.early_shadow_admission = scratch.early_shadow_admission;
        let mut compare_roster = |scene: &CoreScene, expected_cutout, expected_mirror_only| {
            let visible = scene.visible_entities();
            let roster = scene.visible_render_roster();
            let draw_lists = |scratch: &mut FrameScratch, source| {
                scratch.bucketize_with_skin_culling(
                    source,
                    &camera,
                    false,
                    Some(crate::math::Vec3::new(0., -1., -1.)),
                    Some(&StaticPropPreparer),
                    1.0,
                    crate::scene::WaterReflectionScope::Full,
                    Some(&shadow_volumes),
                );
                scratch.cull_shadow_casters(&shadow_volumes);
                assert_eq!(scratch.cutout.len(), expected_cutout);
                assert!(scratch.reflection_only.is_empty());
                assert_eq!(
                    scratch
                        .reflection_cutout
                        .iter()
                        .filter(|obj| { !scratch.cutout.iter().any(|main| Rc::ptr_eq(obj, main)) })
                        .count(),
                    expected_mirror_only
                );
                let ids = |objects: &[Rc<VulkanRenderObject>]| {
                    objects.iter().map(Rc::as_ptr).collect::<Vec<_>>()
                };
                (
                    [
                        ids(&scratch.opaque),
                        ids(&scratch.cutout),
                        ids(&scratch.transparent_ordered),
                        ids(&scratch.reflection_sky),
                        ids(&scratch.reflection_opaque),
                        ids(&scratch.reflection_cutout),
                        ids(&scratch.reflection_only),
                        ids(&scratch.reflection_sun),
                        ids(&scratch.reflection_deferred_skin),
                    ],
                    scratch
                        .shadow_casters
                        .iter()
                        .map(|cascade| ids(cascade))
                        .collect::<Vec<_>>(),
                    scratch
                        .cutout_meta
                        .iter()
                        .map(|meta| (meta.entity_index, meta.object_index))
                        .collect::<Vec<_>>(),
                    scratch
                        .visible_for_prepare
                        .iter()
                        .map(|(object, instance)| (Rc::as_ptr(object), *instance.model().floats()))
                        .collect::<Vec<_>>(),
                    scratch
                        .shadow_for_prepare
                        .iter()
                        .map(|(object, instance)| (Rc::as_ptr(object), *instance.model().floats()))
                        .collect::<Vec<_>>(),
                    scratch.primary_water,
                )
            };
            let original = draw_lists(&mut scratch, CullSource::Visible(&visible));
            assert_eq!(
                original,
                draw_lists(&mut scratch, CullSource::Roster(&roster))
            );
            assert_eq!(
                original,
                draw_lists(&mut indexed, CullSource::Roster(&roster))
            );
        };
        compare_roster(scene_core, 2, 0);
        sibling
            .transform()
            .borrow_mut()
            .set_position(&crate::math::Vec3::new(20., 0., -2.));
        sibling.update_world_transform(&Transform::new());
        compare_roster(scene_core, 1, 0);
        sibling
            .transform()
            .borrow_mut()
            .set_position(&crate::math::Vec3::new(0., 0., -2.));
        sibling.update_world_transform(&Transform::new());
        compare_roster(scene_core, 2, 0);
        parent.set_visible(false);
        compare_roster(scene_core, 1, 0);
        parent.set_visible(true);
        sibling.set_rendering_component(None);
        compare_roster(scene_core, 1, 0);
        sibling.set_rendering_component(Some(component));
        compare_roster(scene_core, 2, 0);
        parent
            .inner::<CoreEntity>()
            .detach_first("roster sibling")
            .unwrap();
        compare_roster(scene_core, 1, 0);
        prop.attach(sibling.clone());
        prop.update_world_transform(&Transform::new());
        compare_roster(scene_core, 2, 0);
        prop.inner::<CoreEntity>()
            .detach_first("roster sibling")
            .unwrap();
        prop.transform()
            .borrow_mut()
            .set_position(&crate::math::Vec3::new(0., -1.25, -2.));
        prop.update_world_transform(&Transform::new());
        compare_roster(scene_core, 0, 1);
        let replacement_scene = CoreScene::create();
        sibling
            .transform()
            .borrow_mut()
            .set_position(&crate::math::Vec3::new(0., 0., -2.));
        sibling.update_world_transform(&Transform::new());
        replacement_scene.add_entity(sibling);
        replacement_scene.add_entity(water.clone());
        compare_roster(replacement_scene.inner::<CoreScene>(), 1, 0);
        compare_roster(scene_core, 0, 1);
        scratch.producer_admission = false;
        water.set_rendering_component(Some(Rc::new(RenderingComponent::new())));
        scratch.bucketize_visible(
            &[prop.clone(), water],
            &camera,
            false,
            None,
            Some(&StaticPropPreparer),
            1.0,
            crate::scene::WaterReflectionScope::Full,
        );
        assert!(scratch.primary_water.is_none());
        assert_eq!(scratch.pending_reflection_candidates(), 0);
        assert!(scratch.reflection_only.is_empty());
        let rendering = prop.get_rendering_component().unwrap();
        use crate::rendering::vulkan::rigid_group::BoundsSample;
        let sample = || {
            rendering
                .rigid_group()
                .sample_world_bounds(&rendering, prop.world_transform().matrix())
        };
        prop.transform()
            .borrow_mut()
            .set_position(&crate::math::Vec3::new(27., 0., -2.));
        prop.update_world_transform(&Transform::new());
        let BoundsSample::Updated(updated) = sample() else {
            panic!("Moved rigid producer did not refresh its bounds");
        };
        assert!(matches!(sample(), BoundsSample::Reused(bounds) if bounds == updated));
        rigid.update_vertices(&|_| {});
        assert!(matches!(sample(), BoundsSample::Unsupported));
        scratch.rigid_group_admission = false;

        for blend in [
            crate::rendering::BlendMode::Opaque,
            crate::rendering::BlendMode::AlphaBlend,
            crate::rendering::BlendMode::Additive,
        ] {
            let definition = MaterialDef::builder(&TEXTURED_NO_LIGHT_PROGRAM)
                .blend(blend)
                .build();
            let material = Rc::new(VulkanMaterial::new(
                &definition,
                &device,
                &allocator,
                &runner,
                &mut VulkanTextureStore::new(),
                &shaders,
                &descriptors,
            ));
            let colored = VulkanRenderObject::new(
                VertexBuffer::new(VertexComponents::POSITION, 1),
                vec![0],
                material.clone(),
                true,
                &allocator,
                &runner,
                &manager,
                &descriptors,
            )
            .unwrap();
            for alpha in [254, 127, 0] {
                assert!(colored.set_color_override(Some([51, 102, 153, alpha])));
                assert_eq!(
                    colored.material().key().blend,
                    if blend == crate::rendering::BlendMode::Additive {
                        blend
                    } else {
                        crate::rendering::BlendMode::AlphaBlend
                    },
                );
                let expected = [51, 102, 153, alpha].map(|channel| channel as f32 / 255.);
                for (actual, expected) in colored.material().params().tint.into_iter().zip(expected)
                {
                    assert!((actual - expected).abs() < 0.0001);
                }
                assert_eq!(material.params().tint, [1.; 4]);
            }
            assert!(colored.set_color_override(None));
            assert!(Rc::ptr_eq(colored.material_rc(), &material));
        }
        frames[1].prepare(&[entity.clone()]);
        drop(entity);
        drop(object);
        frames[0].prepare(&[]);
        assert!(
            weak.upgrade().is_some(),
            "other submission still owns the draw"
        );
        frames[1].prepare(&[]);
        assert!(
            weak.upgrade().is_none(),
            "retired submissions release the draw"
        );
        const TEST_ACTOR_PROGRAM: crate::rendering::ProgramDesc = crate::rendering::ProgramDesc {
            id: "test.draw_frame.actor",
            vertex_components: VertexComponents::POSITION.union(VertexComponents::TEXCOORD),
            blend_alpha: crate::rendering::BlendAlphaPolicy::Standard,
            alpha_test_disables_blend: false,
            billboard: crate::rendering::BillboardMode::None,
            supports_actor_alpha_tint: true,
            uses_instance_lights: false,
            shadow_caster: crate::rendering::ShadowCasterPolicy::None,
            color_override: crate::rendering::ColorOverridePolicy::Unsupported,
            surface_role: crate::rendering::SurfaceRole::Standard,
            custom_spec_constants: &[],
            vulkan: crate::rendering::VulkanProgramArtifacts::Spirv {
                vert: include_bytes!(concat!(env!("OUT_DIR"), "/simple_triangle.vert.spv")),
                frag: include_bytes!(concat!(env!("OUT_DIR"), "/simple_triangle.frag.spv")),
            },
            vitagl: crate::rendering::VitaGlProgramArtifacts::Unsupported,
        };
        let actor_def = MaterialDef::builder(&TEST_ACTOR_PROGRAM)
            .params(crate::rendering::MaterialParams {
                tint: [0.7, 0.8, 0.9, 0.8],
                ..Default::default()
            })
            .build();
        let actor_material = Rc::new(VulkanMaterial::new(
            &actor_def,
            &device,
            &allocator,
            &runner,
            &mut VulkanTextureStore::new(),
            &shaders,
            &descriptors,
        ));
        let make_actor = || {
            Rc::new(
                VulkanRenderObject::new(
                    VertexBuffer::new(VertexComponents::POSITION, 1),
                    vec![0],
                    actor_material.clone(),
                    true,
                    &allocator,
                    &runner,
                    &manager,
                    &descriptors,
                )
                .unwrap(),
            )
        };
        let fading = make_actor();
        let sibling = make_actor();
        let actor_entity = crate::scene::CoreEntity::create("model alpha".into(), true);
        let mut component = RenderingComponent::new();
        component.push_render_object(RenderObjectHandle::from_vulkan(fading.clone()));
        component.push_render_object(RenderObjectHandle::from_vulkan(sibling.clone()));
        actor_entity.set_rendering_component(Some(Rc::new(component)));
        assert!(fading.set_alpha_override(Some(0.5)));
        assert_eq!(
            fading.material().key().blend,
            crate::rendering::BlendMode::AlphaBlend
        );
        assert_eq!(
            fading.material().key().depth,
            crate::rendering::DepthMode::TestOnly
        );
        assert_eq!(fading.material().params().tint, [0.7, 0.8, 0.9, 0.4]);
        assert!(Rc::ptr_eq(sibling.material_rc(), &actor_material));
        assert_eq!(sibling.material().params().tint[3], 0.8);
        frames[0].prepare(&[actor_entity.clone()]);
        let alpha_key = Rc::as_ptr(fading.material_rc()) as usize;
        let half_alpha = frames[0]
            .materials
            .get_mut(&alpha_key)
            .unwrap()
            .buffer
            .read_into_vec(std::mem::size_of::<MaterialParamsGpu>());
        assert_eq!(
            f32::from_ne_bytes(half_alpha[12..16].try_into().unwrap()),
            0.4
        );
        assert!(fading.set_alpha_override(Some(0.25)));
        assert!(!fading.set_alpha_override(Some(f32::NAN)));
        actor_material.update_uv_xform([2., 3.], [0.25, 0.5]);
        frames[1].prepare(&[actor_entity.clone()]);
        assert_eq!(fading.material().params().tint[3], 0.2);
        assert_eq!(fading.material().params().uv_scale, [2., 3.]);
        assert_eq!(
            frames[0]
                .materials
                .get_mut(&alpha_key)
                .unwrap()
                .buffer
                .read_into_vec(half_alpha.len()),
            half_alpha,
            "changing model alpha must not rewrite a queued frame"
        );
        assert!(fading.set_alpha_override(Some(-0.25)));
        assert_eq!(fading.material().params().tint[3], 0.);
        assert!(fading.set_alpha_override(None));
        assert!(Rc::ptr_eq(fading.material_rc(), &actor_material));
        assert_eq!(fading.material().key(), actor_material.key());
        assert_eq!(actor_material.params().tint[3], 0.8);
        // Selection highlight tint preserves the authored opaque/alpha-test blend key
        // when no alpha override is active, and composes with alpha override when both are set.
        assert!(fading.set_tint_override(Some([0.5, 0.5, 0.5])));
        assert_eq!(fading.material().key(), actor_material.key());
        assert_eq!(fading.material().params().tint, [0.35, 0.4, 0.45, 0.8]);
        assert!(!fading.set_tint_override(Some([f32::NAN, 1., 1.])));
        assert!(fading.set_alpha_override(Some(0.5)));
        assert_eq!(
            fading.material().key().blend,
            crate::rendering::BlendMode::AlphaBlend
        );
        assert_eq!(fading.material().params().tint, [0.35, 0.4, 0.45, 0.4]);
        assert!(fading.set_alpha_override(None));
        assert_eq!(fading.material().key(), actor_material.key());
        assert_eq!(fading.material().params().tint, [0.35, 0.4, 0.45, 0.8]);
        assert!(fading.set_tint_override(None));
        assert!(Rc::ptr_eq(fading.material_rc(), &actor_material));
        assert!(!clipped.set_tint_override(Some([0.5, 0.5, 0.5])));
        assert!(clipped.set_tint_override(None));
        assert!(!clipped.set_alpha_override(Some(0.5)));
        assert!(clipped.set_alpha_override(None));
        frames[0].prepare(&[actor_entity]);
        assert!(!frames[0].materials.contains_key(&alpha_key));
        frames[1].prepare(&[]);
        for id in reserved {
            manager.deallocate_buffer(id);
        }
    }
    device.wait_idle();
    device.destroy_command_pool(command_pool);
}
