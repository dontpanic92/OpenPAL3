use super::buffer::{Buffer, BufferType};
use super::descriptor_managers::DescriptorManager;
use super::descriptor_pool::DescriptorPool;
use super::material::VulkanMaterial;
use super::pipeline_manager::PipelineManager;
use super::render_object::VulkanRenderObject;
use super::uniform_buffers::{
    DynamicUniformBufferManager, MaterialParamsGpu, PerInstanceUniformBuffer,
};
use crate::comdef::{IEntity, IEntityExt};
use crate::math::Mat44;
use crate::rendering::{Pal3QuadDraw, ShaderProgram};
use ash::vk;
use crosscom::ComRc;
use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::rc::Rc;

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum QuadPrepareFailure {
    Descriptor(usize),
    VertexUpload,
    ModelBuffer,
}

struct FrameObject {
    object: Rc<VulkanRenderObject>,
    vertices: Option<Buffer>,
    revision: u64,
}

struct FrameMaterial {
    _material: Rc<VulkanMaterial>,
    buffer: Buffer,
    descriptor_set: vk::DescriptorSet,
    revision: u64,
    descriptor_manager: Rc<DescriptorManager>,
    descriptor_pool: Rc<DescriptorPool>,
}

struct FrameQuad {
    material: Rc<VulkanMaterial>,
    descriptor_set: vk::DescriptorSet,
    descriptor_manager: Rc<DescriptorManager>,
    first_vertex: u32,
    vertex_count: u32,
    model_slot: usize,
}

impl Drop for FrameQuad {
    fn drop(&mut self) {
        self.descriptor_manager
            .free_per_object_descriptor_set(self.descriptor_set);
    }
}

impl Drop for FrameMaterial {
    fn drop(&mut self) {
        self.descriptor_manager
            .free_material_params_descriptor_set(&self.descriptor_pool, self.descriptor_set);
    }
}

/// GPU snapshots and resource references owned by one submission slot.
/// Prepare or retire this slot only after its submission fence signals.
pub(super) struct DrawFrame {
    // Drop GPU resources before the allocator/device-owning managers.
    models: Buffer,
    objects: HashMap<usize, FrameObject>,
    materials: HashMap<usize, FrameMaterial>,
    quad_vertices: Option<Buffer>,
    quads: Vec<FrameQuad>,
    allocator: Rc<vk_mem::Allocator>,
    descriptor_manager: Rc<DescriptorManager>,
    material_pool: Rc<DescriptorPool>,
    descriptor_set: vk::DescriptorSet,
    alignment: u64,
    used_objects: HashSet<usize>,
    used_materials: HashSet<usize>,
    matrices: Vec<(usize, Mat44)>,
    #[cfg(test)]
    pub(super) quad_failure: Option<QuadPrepareFailure>,
}

impl DrawFrame {
    pub fn new(
        allocator: &Rc<vk_mem::Allocator>,
        descriptor_manager: &Rc<DescriptorManager>,
        manager: &DynamicUniformBufferManager,
    ) -> Self {
        let models = Buffer::new_dynamic_buffer(
            allocator,
            BufferType::Uniform,
            manager.alignment() as usize,
            64,
        )
        .expect("allocate frame model buffer");
        let descriptor_set = descriptor_manager
            .dub_descriptor_manager()
            .allocate_descriptor_sets(&models);
        Self {
            allocator: allocator.clone(),
            descriptor_manager: descriptor_manager.clone(),
            material_pool: descriptor_manager.create_frame_material_pool(),
            models,
            descriptor_set,
            alignment: manager.alignment(),
            objects: HashMap::new(),
            materials: HashMap::new(),
            quad_vertices: None,
            quads: Vec::new(),
            used_objects: HashSet::new(),
            used_materials: HashSet::new(),
            matrices: Vec::new(),
            #[cfg(test)]
            quad_failure: None,
        }
    }

    pub fn prepare(&mut self, entities: &[ComRc<IEntity>]) -> u64 {
        self.prepare_with_quads(entities, &[])
    }

    pub fn prepare_with_quads(
        &mut self,
        entities: &[ComRc<IEntity>],
        quads: &[(Pal3QuadDraw, Rc<VulkanMaterial>)],
    ) -> u64 {
        self.used_objects.clear();
        self.used_materials.clear();
        self.matrices.clear();
        let mut count = 0;
        for entity in entities {
            if let Some(component) = entity.get_rendering_component() {
                let world = entity.world_transform();
                let shadow = if entity
                    .get_component(crate::comdef::IBillboardComponent::uuid())
                    .is_some()
                {
                    crate::components::billboard::billboard_shadow_matrix(
                        world.matrix(),
                        entity.transform().borrow().matrix(),
                    )
                } else {
                    *world.matrix()
                };
                for object in component.vulkan_render_objects() {
                    self.prepare_object(object);
                    self.matrices.push((object.dub_index(), *world.matrix()));
                    self.matrices.push((object.shadow_dub_index(), shadow));
                    count += 1;
                }
            }
        }
        self.objects
            .retain(|key, _| self.used_objects.contains(key));
        let required = self
            .matrices
            .iter()
            .map(|(id, _)| id + 1)
            .max()
            .unwrap_or(0);
        self.quads.clear();
        self.ensure_model_capacity(required);
        let scene_matrices = self.matrices.len();
        if let Err(error) = self.try_prepare_quads(required, quads) {
            // Unlike the native per-draw skip, reject the whole quad batch
            // rather than publish a partially prepared ordering.
            self.quads.clear();
            self.matrices.truncate(scene_matrices);
            log::warn!("Skipping native quad frame after preparation failure: {error}");
        }
        self.materials
            .retain(|key, _| self.used_materials.contains(key));
        if self.matrices.is_empty() {
            return count;
        }
        let alignment = self.alignment;
        self.models.map_memory_do(|dst| {
            for (id, matrix) in &self.matrices {
                unsafe {
                    (dst.add(*id * alignment as usize) as *mut PerInstanceUniformBuffer)
                        .write(PerInstanceUniformBuffer::_new(matrix));
                }
            }
        });
        count + self.quads.len() as u64
    }

    fn try_prepare_quads(
        &mut self,
        required: usize,
        quads: &[(Pal3QuadDraw, Rc<VulkanMaterial>)],
    ) -> Result<(), Box<dyn Error>> {
        let model_count = required
            .checked_add(quads.len())
            .ok_or(vk::Result::ERROR_OUT_OF_HOST_MEMORY)?;
        let size = quads
            .iter()
            .try_fold(0usize, |size, (draw, _)| {
                size.checked_add(draw.vertices.data().len())
            })
            .filter(|&size| size / 24 <= u32::MAX as usize)
            .ok_or(vk::Result::ERROR_OUT_OF_HOST_MEMORY)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size)?;
        self.quads.try_reserve(quads.len())?;
        self.matrices.try_reserve(quads.len())?;
        for (index, (draw, material)) in quads.iter().enumerate() {
            let first_vertex = u32::try_from(bytes.len() / 24)?;
            bytes.extend_from_slice(draw.vertices.data());
            let mut matrix = Mat44::new_identity();
            for row in 0..4 {
                for column in 0..4 {
                    matrix[row][column] = draw.local_to_clip[row][column];
                }
            }
            let model_slot = required + index;
            self.matrices.push((model_slot, matrix));
            #[cfg(test)]
            self.check_quad_failure(QuadPrepareFailure::Descriptor(index))?;
            if material.key().program == ShaderProgram::Pal3Particle {
                self.try_prepare_material(material)?;
            }
            self.quads.push(FrameQuad {
                material: material.clone(),
                descriptor_set: self
                    .descriptor_manager
                    .allocate_per_object_descriptor_set(material)?,
                descriptor_manager: self.descriptor_manager.clone(),
                first_vertex,
                vertex_count: draw.vertices.count() as u32,
                model_slot,
            });
        }
        if !bytes.is_empty() {
            #[cfg(test)]
            self.check_quad_failure(QuadPrepareFailure::VertexUpload)?;
            if let Some(buffer) = self
                .quad_vertices
                .as_mut()
                .filter(|b| b.element_count() as usize >= bytes.len())
            {
                buffer.try_copy_memory_from(&bytes)?;
            } else {
                self.quad_vertices = Some(Buffer::new_dynamic_buffer_with_data(
                    &self.allocator,
                    BufferType::Vertex,
                    &bytes,
                )?);
            }
        }
        #[cfg(test)]
        if !quads.is_empty() {
            self.check_quad_failure(QuadPrepareFailure::ModelBuffer)?;
        }
        self.try_ensure_model_capacity(model_count)?;
        Ok(())
    }

    #[cfg(test)]
    fn check_quad_failure(&mut self, stage: QuadPrepareFailure) -> Result<(), Box<dyn Error>> {
        if self.quad_failure == Some(stage) {
            self.quad_failure = None;
            Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY.into())
        } else {
            Ok(())
        }
    }

    /// Called inside the main scene render pass, before UI. Never bucket or
    /// depth-sort native packets: manager-slot and dense-primitive order matter.
    pub fn record_quads(
        &self,
        device: &super::device::Device,
        command_buffer: vk::CommandBuffer,
        pipelines: &mut PipelineManager,
    ) {
        if self.quads.is_empty() {
            return;
        }
        let Some(vertices) = &self.quad_vertices else {
            return;
        };
        device.cmd_bind_vertex_buffers(command_buffer, 0, &[vertices.vk_buffer()], &[0]);
        for quad in &self.quads {
            let pipeline = pipelines.create_pipeline_if_not_exist(&quad.material);
            device.cmd_bind_pipeline(
                command_buffer,
                vk::PipelineBindPoint::GRAPHICS,
                pipeline.vk_pipeline(),
            );
            device.cmd_bind_descriptor_sets(
                command_buffer,
                vk::PipelineBindPoint::GRAPHICS,
                pipeline.pipeline_layout().vk_pipeline_layout(),
                1,
                &[self.descriptor_set, quad.descriptor_set],
                &[self.get_offset(quad.model_slot) as u32],
            );
            if quad.material.key().program == ShaderProgram::Pal3Particle {
                device.cmd_bind_descriptor_sets(
                    command_buffer,
                    vk::PipelineBindPoint::GRAPHICS,
                    pipeline.pipeline_layout().vk_pipeline_layout(),
                    3,
                    &[self.material_descriptor_set(&quad.material)],
                    &[],
                );
            }
            unsafe {
                device.vk_device().cmd_draw(
                    command_buffer,
                    quad.vertex_count,
                    1,
                    quad.first_vertex,
                    0,
                );
            }
        }
    }

    fn ensure_model_capacity(&mut self, required: usize) {
        self.try_ensure_model_capacity(required)
            .expect("grow frame model buffer");
    }

    fn try_ensure_model_capacity(&mut self, required: usize) -> Result<(), Box<dyn Error>> {
        if required <= self.models.element_count() as usize {
            return Ok(());
        }
        let models = Buffer::new_dynamic_buffer(
            &self.allocator,
            BufferType::Uniform,
            self.alignment as usize,
            required
                .checked_next_power_of_two()
                .ok_or(vk::Result::ERROR_OUT_OF_HOST_MEMORY)?,
        )?;
        let descriptors = self.descriptor_manager.dub_descriptor_manager();
        let descriptor_set = descriptors.try_allocate_descriptor_sets(&models)?;
        descriptors.free_descriptor_set(self.descriptor_set);
        self.descriptor_set = descriptor_set;
        self.models = models;
        Ok(())
    }

    fn prepare_object(&mut self, object: &Rc<VulkanRenderObject>) {
        let key = Rc::as_ptr(object) as usize;
        self.used_objects.insert(key);
        let revision = object.vertex_revision();
        let entry = self.objects.entry(key).or_insert_with(|| FrameObject {
            object: object.clone(),
            vertices: None,
            revision: 0,
        });
        if object.has_dynamic_vertices() {
            if let Some(buffer) = &mut entry.vertices {
                if entry.revision != revision {
                    buffer.copy_memory_from(object.vertices().data());
                }
            } else {
                entry.vertices = Some(
                    Buffer::new_dynamic_buffer_with_data(
                        &self.allocator,
                        BufferType::Vertex,
                        object.vertices().data(),
                    )
                    .expect("allocate frame vertex buffer"),
                );
            }
            entry.revision = revision;
        }
        let material = object.material_rc();
        self.try_prepare_material(material)
            .expect("prepare frame material");
    }

    fn try_prepare_material(
        &mut self,
        material: &Rc<VulkanMaterial>,
    ) -> Result<(), Box<dyn Error>> {
        let key = Rc::as_ptr(material) as usize;
        self.used_materials.insert(key);
        let revision = material.revision();
        let entry = match self.materials.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let buffer = Buffer::new_dynamic_buffer_with_data(
                    &self.allocator,
                    BufferType::Uniform,
                    &[MaterialParamsGpu::from_params(&material.params())],
                )?;
                let descriptor_set = self
                    .descriptor_manager
                    .allocate_material_params_descriptor_set(&self.material_pool, &buffer)?;
                entry.insert(FrameMaterial {
                    _material: material.clone(),
                    buffer,
                    descriptor_set,
                    revision,
                    descriptor_manager: self.descriptor_manager.clone(),
                    descriptor_pool: self.material_pool.clone(),
                })
            }
        };
        if entry.revision != revision {
            entry
                .buffer
                .try_copy_memory_from(&[MaterialParamsGpu::from_params(&material.params())])?;
            entry.revision = revision;
        }
        Ok(())
    }

    pub fn vertex_buffer(&self, object: &VulkanRenderObject) -> vk::Buffer {
        let entry = &self.objects[&(object as *const _ as usize)];
        entry
            .vertices
            .as_ref()
            .or_else(|| entry.object.vertex_buffer())
            .unwrap()
            .vk_buffer()
    }

    pub fn material_descriptor_set(&self, material: &VulkanMaterial) -> vk::DescriptorSet {
        self.materials[&(material as *const _ as usize)].descriptor_set
    }

    pub fn descriptor_set(&self) -> vk::DescriptorSet {
        self.descriptor_set
    }

    pub fn get_offset(&self, id: usize) -> u64 {
        self.alignment * id as u64
    }
}

impl Drop for DrawFrame {
    fn drop(&mut self) {
        self.descriptor_manager
            .dub_descriptor_manager()
            .free_descriptor_set(self.descriptor_set);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        adhoc_command_runner::AdhocCommandRunner, device::Device, instance::Instance,
        shader_cache::VulkanShaderCache, texture::VulkanTextureStore,
    };
    use super::*;
    use crate::math::Transform;
    use crate::rendering::{
        MaterialDef, RenderObject, RenderObjectHandle, RenderingComponent, SamplerDef,
        ShaderProgram, TextureStore, VertexBuffer, VertexComponents,
    };
    use std::sync::Arc;

    fn model_snapshot(frame: &mut DrawFrame, id: usize) -> Vec<u8> {
        let offset = frame.get_offset(id) as usize;
        let end = offset + std::mem::size_of::<PerInstanceUniformBuffer>();
        frame.models.read_into_vec(end)[offset..end].to_vec()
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
        let allocator = Rc::new(unsafe {
            vk_mem::Allocator::new(vk_mem::AllocatorCreateInfo::new(
                instance.vk_instance(),
                device.vk_device(),
                physical_device,
            ))
            .unwrap()
        });
        let command_pool = device
            .create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(queue_family),
            )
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
            let texture =
                TextureStore::get_or_update_opaque("test::frame-snapshot-texture", || {
                    Some(image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])))
                });
            let def = MaterialDef::builder(ShaderProgram::Pal3Prop)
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
            let object_key = Rc::as_ptr(&object) as usize;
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
                vertices
                    .set_vertex_blob(0, |bytes| bytes[0..4].copy_from_slice(&7f32.to_ne_bytes()))
            });
            material.update_uv_xform([2., 3.], [0.25, 0.5]);
            let mut matrix = Mat44::new_identity();
            matrix[0][3] = 5.;
            let mut transform = Transform::new();
            transform.set_matrix(matrix);
            entity.update_world_transform(&transform);
            frames[1].prepare(&[entity.clone()]);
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
            assert_ne!(
                model_snapshot(&mut frames[1], object.dub_index()),
                old_models
            );
            assert_ne!(
                model_snapshot(&mut frames[1], object.shadow_dub_index()),
                old_shadow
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
            frames[0].prepare(&[entity.clone()]);
            assert_eq!(
                frames[0].vertex_buffer(&object),
                vertex_handle,
                "reuse allocation when updating a retired frame"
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
            let clip_def = MaterialDef::builder(ShaderProgram::TexturedNoLight).build();
            let clip_material = Rc::new(VulkanMaterial::new(
                &clip_def,
                &device,
                &allocator,
                &runner,
                &mut VulkanTextureStore::new(),
                &shaders,
                &descriptors,
            ));
            let make_object = || {
                Rc::new(
                    VulkanRenderObject::new(
                        VertexBuffer::new(VertexComponents::POSITION, 1),
                        vec![0],
                        clip_material.clone(),
                        true,
                        &allocator,
                        &runner,
                        &manager,
                        &descriptors,
                    )
                    .unwrap(),
                )
            };
            let clipped = make_object();
            let sibling = make_object();
            assert!(clipped.set_camera_clip(Some(([10., 20., 30.], 1200.))));
            let base_params = clip_material.params();
            let mut world = Transform::new();
            world
                .scale_local(&crate::math::Vec3::new(2., 3., 4.))
                .rotate_axis_angle(&crate::math::Vec3::UP, std::f32::consts::FRAC_PI_2)
                .set_position(&crate::math::Vec3::new(100., 200., 300.));
            let center = crate::math::Vec3::new(220., 260., 280.);
            let camera_at =
                |distance| crate::math::Vec3::new(center.x, center.y + distance, center.z);
            clipped.update_camera_clip(world.matrix(), &camera_at(1225.));
            assert!(!clipped.camera_clipped());
            assert_eq!(
                clipped.material().key().blend,
                crate::rendering::BlendMode::AlphaBlend
            );
            assert_eq!(
                clipped.material().key().depth,
                crate::rendering::DepthMode::TestOnly
            );
            assert!(
                (clipped.material().params().tint[3] - base_params.tint[3] * 128. / 255.).abs()
                    < 0.0001
            );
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
            clipped.update_camera_clip(world.matrix(), &camera_at(1250.));
            assert!(!clipped.camera_clipped());
            assert!(Rc::ptr_eq(clipped.material_rc(), &clip_material));
            assert_eq!(clipped.material().key(), clip_material.key());
            assert_eq!(clip_material.params(), base_params);
            clipped.update_camera_clip(world.matrix(), &camera_at(1199.));
            assert!(clipped.camera_clipped());
            assert!(clipped.set_camera_clip(None));
            assert!(!clipped.camera_clipped());
            assert!(Rc::ptr_eq(clipped.material_rc(), &clip_material));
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
            let actor_def = MaterialDef::builder(ShaderProgram::Pal3Actor)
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
}
