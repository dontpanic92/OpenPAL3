use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use ash::vk::{
    CommandBuffer, CommandBufferAllocateInfo, DescriptorPoolResetFlags, ShaderStageFlags,
};
use ash::{
    prelude::VkResult,
    vk::{
        Buffer, BufferCopy, BufferImageCopy, BufferMemoryBarrier, CommandBufferBeginInfo,
        CommandBufferResetFlags, CommandPool, CommandPoolCreateInfo, CopyDescriptorSet,
        DependencyFlags, DescriptorPool, DescriptorPoolCreateInfo, DescriptorSet,
        DescriptorSetAllocateInfo, DescriptorSetLayout, DescriptorSetLayoutCreateInfo, DeviceSize,
        Fence, Framebuffer, FramebufferCreateInfo, GraphicsPipelineCreateInfo, Image, ImageLayout,
        ImageMemoryBarrier, ImageView, ImageViewCreateInfo, IndexType, MemoryBarrier,
        PhysicalDevice, Pipeline, PipelineBindPoint, PipelineCache, PipelineLayout,
        PipelineLayoutCreateInfo, PipelineStageFlags, Queue, RenderPass, RenderPassBeginInfo,
        RenderPassCreateInfo, Sampler, SamplerCreateInfo, Semaphore, SemaphoreCreateInfo,
        ShaderModule, ShaderModuleCreateInfo, SubmitInfo, SubpassContents, WriteDescriptorSet,
    },
};

use crate::math::Rect;

use super::{creation_helpers, instance::Instance};

pub struct Device {
    instance: Rc<Instance>,
    physical_device: PhysicalDevice,
    device: ash::Device,
    owned: bool,
    pipeline_cache: Cell<PipelineCache>,
    pipeline_cache_path: Option<PathBuf>,
    #[cfg(test)]
    framebuffer_failure_after: Cell<Option<usize>>,
    #[cfg(test)]
    live_framebuffers: Cell<usize>,
}

impl Device {
    #[cfg(test)]
    pub fn new(
        instance: Rc<Instance>,
        physical_device: PhysicalDevice,
        graphics_queue_family_index: u32,
    ) -> Self {
        Self::try_new(instance, physical_device, graphics_queue_family_index, None)
            .expect("create Vulkan device")
    }

    pub fn try_new(
        instance: Rc<Instance>,
        physical_device: PhysicalDevice,
        graphics_queue_family_index: u32,
        cache_namespace: Option<&str>,
    ) -> ash::prelude::VkResult<Self> {
        let device = creation_helpers::create_device(
            &instance.vk_instance(),
            physical_device,
            graphics_queue_family_index,
        )?;

        let namespace = cache_namespace
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_PIPELINE_CACHE_NAMESPACE);
        let pipeline_cache_path = pipeline_cache_disk_path(namespace);
        let initial_data = pipeline_cache_path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .unwrap_or_default();
        let pipeline_cache = unsafe {
            let mut info = ash::vk::PipelineCacheCreateInfo::default();
            if !initial_data.is_empty() {
                info = info.initial_data(&initial_data);
            }
            match device.create_pipeline_cache(&info, None) {
                Ok(cache) => cache,
                Err(e) => {
                    log::warn!(
                        "Failed to create vk::PipelineCache (initial_data_len={}): {:?}; \
                         retrying with empty cache",
                        initial_data.len(),
                        e
                    );
                    device
                        .create_pipeline_cache(&ash::vk::PipelineCacheCreateInfo::default(), None)
                        .unwrap_or(PipelineCache::null())
                }
            }
        };

        Ok(Self {
            instance,
            physical_device,
            device,
            owned: true,
            pipeline_cache: Cell::new(pipeline_cache),
            pipeline_cache_path,
            #[cfg(test)]
            framebuffer_failure_after: Cell::new(None),
            #[cfg(test)]
            live_framebuffers: Cell::new(0),
        })
    }

    pub(super) fn hosted(
        instance: Rc<Instance>,
        physical_device: PhysicalDevice,
        device: ash::Device,
    ) -> Self {
        Self {
            instance,
            physical_device,
            device,
            owned: false,
            pipeline_cache: Cell::new(PipelineCache::null()),
            pipeline_cache_path: None,
            #[cfg(test)]
            framebuffer_failure_after: Cell::new(None),
            #[cfg(test)]
            live_framebuffers: Cell::new(0),
        }
    }

    pub fn vk_device(&self) -> &ash::Device {
        &self.device
    }

    pub(super) fn instance(&self) -> &Rc<Instance> {
        &self.instance
    }

    pub(super) fn physical_device(&self) -> PhysicalDevice {
        self.physical_device
    }

    pub fn get_device_queue(&self, queue_family_index: u32, queue_index: u32) -> Queue {
        unsafe {
            self.device
                .get_device_queue(queue_family_index, queue_index)
        }
    }

    pub fn create_command_pool(
        &self,
        create_info: &CommandPoolCreateInfo,
    ) -> VkResult<CommandPool> {
        unsafe { self.device.create_command_pool(&create_info, None) }
    }

    pub fn destroy_command_pool(&self, command_pool: CommandPool) {
        unsafe {
            self.device.destroy_command_pool(command_pool, None);
        }
    }

    pub fn create_descriptor_pool(
        &self,
        create_info: &DescriptorPoolCreateInfo,
    ) -> VkResult<DescriptorPool> {
        unsafe { self.device.create_descriptor_pool(&create_info, None) }
    }

    pub fn create_descriptor_set_layout(
        &self,
        create_info: &DescriptorSetLayoutCreateInfo,
    ) -> VkResult<DescriptorSetLayout> {
        unsafe { self.device.create_descriptor_set_layout(&create_info, None) }
    }

    pub fn allocate_descriptor_sets(
        &self,
        create_info: &DescriptorSetAllocateInfo,
    ) -> VkResult<Vec<DescriptorSet>> {
        unsafe { self.device.allocate_descriptor_sets(&create_info) }
    }

    pub fn update_descriptor_sets(
        &self,
        write_descriptor_sets: &[WriteDescriptorSet],
        copy_descriptor_sets: &[CopyDescriptorSet],
    ) {
        unsafe {
            self.device
                .update_descriptor_sets(write_descriptor_sets, copy_descriptor_sets)
        }
    }

    pub fn reset_descriptor_pool(&self, pool: DescriptorPool) -> VkResult<()> {
        unsafe {
            self.device
                .reset_descriptor_pool(pool, DescriptorPoolResetFlags::empty())
        }
    }

    pub fn free_descriptor_sets(&self, pool: DescriptorPool, descriptor_sets: &[DescriptorSet]) {
        unsafe {
            let _ = self.device.free_descriptor_sets(pool, descriptor_sets);
        }
    }

    pub fn destroy_descriptor_set_layout(&self, descriptor_set_layout: DescriptorSetLayout) {
        unsafe {
            self.device
                .destroy_descriptor_set_layout(descriptor_set_layout, None);
        }
    }

    pub fn destroy_descriptor_pool(&self, descriptor_pool: DescriptorPool) {
        unsafe {
            self.device.destroy_descriptor_pool(descriptor_pool, None);
        }
    }

    pub fn allocate_command_buffers(
        &self,
        allocation_info: &CommandBufferAllocateInfo,
    ) -> VkResult<Vec<CommandBuffer>> {
        unsafe { self.device.allocate_command_buffers(&allocation_info) }
    }

    pub fn begin_command_buffer(
        &self,
        command_buffer: CommandBuffer,
        begin_info: &CommandBufferBeginInfo,
    ) -> VkResult<()> {
        unsafe {
            self.device
                .begin_command_buffer(command_buffer, &begin_info)
        }
    }

    pub fn cmd_copy_buffer(
        &self,
        command_buffer: CommandBuffer,
        src_buffer: Buffer,
        dst_buffer: Buffer,
        regions: &[BufferCopy],
    ) {
        unsafe {
            self.device
                .cmd_copy_buffer(command_buffer, src_buffer, dst_buffer, regions);
        }
    }

    pub fn end_command_buffer(&self, command_buffer: CommandBuffer) -> VkResult<()> {
        unsafe { self.device.end_command_buffer(command_buffer) }
    }

    pub fn reset_command_buffer(
        &self,
        command_buffer: CommandBuffer,
        flags: CommandBufferResetFlags,
    ) -> VkResult<()> {
        unsafe { self.device.reset_command_buffer(command_buffer, flags) }
    }

    pub fn cmd_pipeline_barrier(
        &self,
        command_buffer: CommandBuffer,
        src_stage_mask: PipelineStageFlags,
        dst_stage_mask: PipelineStageFlags,
        dependency_flags: DependencyFlags,
        memory_barriers: &[MemoryBarrier],
        buffer_memory_barriers: &[BufferMemoryBarrier],
        image_memory_barriers: &[ImageMemoryBarrier],
    ) {
        unsafe {
            self.device.cmd_pipeline_barrier(
                command_buffer,
                src_stage_mask,
                dst_stage_mask,
                dependency_flags,
                memory_barriers,
                buffer_memory_barriers,
                image_memory_barriers,
            )
        }
    }

    pub fn cmd_copy_buffer_to_image(
        &self,
        command_buffer: CommandBuffer,
        src_buffer: Buffer,
        dst_image: Image,
        dst_image_layout: ImageLayout,
        regions: &[BufferImageCopy],
    ) {
        unsafe {
            self.device.cmd_copy_buffer_to_image(
                command_buffer,
                src_buffer,
                dst_image,
                dst_image_layout,
                regions,
            )
        }
    }

    pub fn cmd_blit_image(
        &self,
        command_buffer: CommandBuffer,
        src_image: Image,
        src_image_layout: ImageLayout,
        dst_image: Image,
        dst_image_layout: ImageLayout,
        regions: &[ash::vk::ImageBlit],
        filter: ash::vk::Filter,
    ) {
        unsafe {
            self.device.cmd_blit_image(
                command_buffer,
                src_image,
                src_image_layout,
                dst_image,
                dst_image_layout,
                regions,
                filter,
            )
        }
    }

    pub fn cmd_begin_render_pass(
        &self,
        command_buffer: CommandBuffer,
        create_info: &RenderPassBeginInfo,
        contents: SubpassContents,
    ) {
        unsafe {
            self.device
                .cmd_begin_render_pass(command_buffer, create_info, contents);
        }
    }

    pub fn cmd_end_render_pass(&self, command_buffer: CommandBuffer) {
        unsafe { self.device.cmd_end_render_pass(command_buffer) }
    }

    pub fn cmd_set_viewport(&self, command_buffer: CommandBuffer, viewport: Rect) {
        unsafe {
            let vp = ash::vk::Viewport::default()
                .x(viewport.x)
                .y(viewport.y)
                .width(viewport.width)
                .height(viewport.height)
                .min_depth(0f32)
                .max_depth(1f32);
            self.device.cmd_set_viewport(command_buffer, 0, &[vp])
        }
    }

    pub fn cmd_bind_pipeline(
        &self,
        command_buffer: CommandBuffer,
        pipeline_bind_point: PipelineBindPoint,
        pipeline: Pipeline,
    ) {
        unsafe {
            self.device
                .cmd_bind_pipeline(command_buffer, pipeline_bind_point, pipeline);
        }
    }

    pub fn cmd_bind_vertex_buffers(
        &self,
        command_buffer: CommandBuffer,
        first_binding: u32,
        buffers: &[Buffer],
        offsets: &[DeviceSize],
    ) {
        unsafe {
            self.device
                .cmd_bind_vertex_buffers(command_buffer, first_binding, buffers, offsets);
        }
    }

    pub fn cmd_bind_index_buffer(
        &self,
        command_buffer: CommandBuffer,
        buffer: Buffer,
        offset: DeviceSize,
        index_type: IndexType,
    ) {
        unsafe {
            self.device
                .cmd_bind_index_buffer(command_buffer, buffer, offset, index_type);
        }
    }

    pub fn cmd_bind_descriptor_sets(
        &self,
        command_buffer: CommandBuffer,
        pipeline_bind_point: PipelineBindPoint,
        layout: PipelineLayout,
        first_set: u32,
        descriptor_sets: &[DescriptorSet],
        dynamic_offsets: &[u32],
    ) {
        unsafe {
            self.device.cmd_bind_descriptor_sets(
                command_buffer,
                pipeline_bind_point,
                layout,
                first_set,
                descriptor_sets,
                dynamic_offsets,
            );
        }
    }

    pub fn cmd_push_constants(
        &self,
        command_buffer: CommandBuffer,
        layout: PipelineLayout,
        stage_flags: ShaderStageFlags,
        offset: u32,
        constants: &[u8],
    ) {
        unsafe {
            self.device
                .cmd_push_constants(command_buffer, layout, stage_flags, offset, constants);
        }
    }

    pub fn cmd_draw_indexed(
        &self,
        command_buffer: CommandBuffer,
        index_count: u32,
        instance_count: u32,
        first_index: u32,
        vertex_offset: i32,
        first_instance: u32,
    ) {
        unsafe {
            self.device.cmd_draw_indexed(
                command_buffer,
                index_count,
                instance_count,
                first_index,
                vertex_offset,
                first_instance,
            );
        }
    }

    pub fn queue_submit(&self, queue: Queue, submits: &[SubmitInfo], fence: Fence) -> VkResult<()> {
        unsafe { self.device.queue_submit(queue, submits, fence) }
    }

    pub fn queue_wait_idle(&self, queue: Queue) -> VkResult<()> {
        crate::perf::count("vulkan.queue.idle_waits", 1);
        unsafe { self.device.queue_wait_idle(queue) }
    }

    pub fn free_command_buffers(
        &self,
        command_pool: CommandPool,
        command_buffers: &[CommandBuffer],
    ) {
        unsafe {
            self.device
                .free_command_buffers(command_pool, &command_buffers)
        }
    }

    pub fn create_image_view(&self, create_info: &ImageViewCreateInfo) -> VkResult<ImageView> {
        unsafe { self.device.create_image_view(&create_info, None) }
    }

    pub fn destroy_image_view(&self, image_view: ImageView) {
        unsafe {
            self.device.destroy_image_view(image_view, None);
        }
    }

    pub fn create_render_pass(&self, create_info: &RenderPassCreateInfo) -> VkResult<RenderPass> {
        unsafe { self.device.create_render_pass(&create_info, None) }
    }

    pub fn destroy_render_pass(&self, render_pass: RenderPass) {
        unsafe { self.device.destroy_render_pass(render_pass, None) }
    }

    pub fn create_graphics_pipelines(
        &self,
        create_infos: &[GraphicsPipelineCreateInfo],
    ) -> Result<Vec<Pipeline>, (Vec<Pipeline>, ash::vk::Result)> {
        // Diagnostic (OHOS only): the BiSheng GPU shader compiler can SIGSEGV
        // while compiling a pipeline; at debug log level record the pipeline
        // state so the crashing pipeline can be identified from the last log
        // line before the crash.
        #[cfg(ohos)]
        if log::log_enabled!(log::Level::Debug) {
            for (index, info) in create_infos.iter().enumerate() {
                unsafe {
                    let stages: &[ash::vk::PipelineShaderStageCreateInfo] =
                        if info.p_stages.is_null() || info.stage_count == 0 {
                            &[]
                        } else {
                            std::slice::from_raw_parts(info.p_stages, info.stage_count as usize)
                        };
                    let modules: Vec<String> = stages
                        .iter()
                        .map(|stage| format!("{:?}", stage.module))
                        .collect();
                    let kinds: Vec<String> = stages
                        .iter()
                        .map(|stage| format!("{:?}", stage.stage))
                        .collect();
                    let raster = info.p_rasterization_state.as_ref();
                    let multisample = info.p_multisample_state.as_ref();
                    let depth = info.p_depth_stencil_state.as_ref();
                    let blend_attachments = info.p_color_blend_state.as_ref().map_or(0, |blend| {
                        if blend.p_attachments.is_null() {
                            0
                        } else {
                            blend.attachment_count
                        }
                    });
                    log::debug!(
                        "[PIPE] create_graphics_pipelines[{}/{}] stages={:?} modules={:?} render_pass={:?} subpass={} samples={:?} polygon={:?} cull={:?} depth_test={:?} depth_write={:?} blend_attachments={}",
                        index,
                        create_infos.len(),
                        kinds,
                        modules,
                        info.render_pass,
                        info.subpass,
                        multisample.map(|m| m.rasterization_samples),
                        raster.map(|r| r.polygon_mode),
                        raster.map(|r| r.cull_mode),
                        depth.map(|d| d.depth_test_enable),
                        depth.map(|d| d.depth_write_enable),
                        blend_attachments,
                    );
                }
            }
        }
        // OHOS: drain all in-flight GPU work before handing the pipeline to
        // the vendor shader compiler. The BiSheng compiler
        // (libbishenggpucompiler_v200.so) SIGSEGVs intermittently when it
        // runs while previous submissions / the driver's async worker are
        // still active (observed right after scene loads that upload many
        // textures). Pipeline creation is rare (once per material variant),
        // so waiting for idle here is cheap.
        #[cfg(ohos)]
        unsafe {
            let _ = self.device.device_wait_idle();
        }
        let result = unsafe {
            self.device
                .create_graphics_pipelines(self.pipeline_cache.get(), create_infos, None)
        };
        match &result {
            Ok(pipelines) => {
                log::debug!("[PIPE] created {} graphics pipeline(s)", pipelines.len());
                // Persist the driver pipeline cache so compiled entries survive
                // a later crash; the next launch can then hit the cache instead
                // of re-invoking the vendor shader compiler. On OHOS this is
                // throttled: calling vkGetPipelineCacheData after every single
                // pipeline creation can destabilize the BiSheng compiler.
                #[cfg(ohos)]
                self.maybe_persist_pipeline_cache();
            }
            Err((_, err)) => log::warn!("[PIPE] create_graphics_pipelines failed: {:?}", err),
        }
        result
    }

    /// OHOS: persist at most once every 2 seconds (first creation persists
    /// immediately). Call `persist_pipeline_cache()` directly to force a flush.
    #[cfg(ohos)]
    fn maybe_persist_pipeline_cache(&self) {
        use std::cell::Cell;
        use std::time::{Duration, Instant};
        thread_local! {
            static LAST: Cell<Option<Instant>> = const { Cell::new(None) };
        }
        let should = LAST.with(|last| {
            let now = Instant::now();
            let ok = match last.get() {
                Some(t) => now.duration_since(t) >= Duration::from_secs(2),
                None => true,
            };
            if ok {
                last.set(Some(now));
            }
            ok
        });
        if should {
            self.persist_pipeline_cache();
        }
    }

    /// Write the in-process `vk::PipelineCache` data to disk now.
    pub fn persist_pipeline_cache(&self) {
        let cache = self.pipeline_cache.get();
        if cache == ash::vk::PipelineCache::null() {
            return;
        }
        let Some(path) = self.pipeline_cache_path.as_ref() else {
            return;
        };
        match unsafe { self.device.get_pipeline_cache_data(cache) } {
            Ok(bytes) if !bytes.is_empty() => {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if let Err(e) = std::fs::write(path, &bytes) {
                    log::warn!("Failed to persist vk::PipelineCache to {:?}: {:?}", path, e);
                } else {
                    log::debug!(
                        "persisted vk::PipelineCache ({} bytes) to {:?}",
                        bytes.len(),
                        path
                    );
                }
            }
            Ok(_) => {}
            Err(e) => log::warn!("get_pipeline_cache_data failed: {:?}", e),
        }
    }

    pub fn destroy_pipeline(&self, pipeline: Pipeline) {
        unsafe { self.device.destroy_pipeline(pipeline, None) }
    }

    pub fn create_pipeline_layout(
        &self,
        create_info: &PipelineLayoutCreateInfo,
    ) -> VkResult<PipelineLayout> {
        unsafe { self.device.create_pipeline_layout(&create_info, None) }
    }

    pub fn destroy_pipeline_layout(&self, pipeline_layout: PipelineLayout) {
        unsafe { self.device.destroy_pipeline_layout(pipeline_layout, None) }
    }

    pub fn create_sampler(&self, create_info: &SamplerCreateInfo) -> VkResult<Sampler> {
        unsafe { self.device.create_sampler(&create_info, None) }
    }

    pub fn destroy_sampler(&self, sampler: Sampler) {
        unsafe { self.device.destroy_sampler(sampler, None) }
    }

    pub fn create_shader_module(
        &self,
        create_info: &ShaderModuleCreateInfo,
    ) -> VkResult<ShaderModule> {
        let result = unsafe { self.device.create_shader_module(create_info, None) };
        // Diagnostic (OHOS only): log the SPIR-V size, content hash and handle
        // so pipeline logs (which print module handles) can be mapped back to
        // a shader when the BiSheng compiler crashes.
        #[cfg(ohos)]
        if log::log_enabled!(log::Level::Debug) {
            let hash = unsafe {
                let words: &[u32] = if create_info.p_code.is_null() || create_info.code_size == 0 {
                    &[]
                } else {
                    std::slice::from_raw_parts(create_info.p_code, create_info.code_size / 4)
                };
                let mut h: u64 = 0xcbf29ce484222325;
                for word in words {
                    for byte in word.to_le_bytes() {
                        h ^= u64::from(byte);
                        h = h.wrapping_mul(0x100000001b3);
                    }
                }
                h
            };
            match &result {
                Ok(module) => log::debug!(
                    "[PIPE] create_shader_module size={} hash=0x{:016x} -> {:?}",
                    create_info.code_size,
                    hash,
                    module
                ),
                Err(err) => log::warn!(
                    "[PIPE] create_shader_module size={} hash=0x{:016x} failed: {:?}",
                    create_info.code_size,
                    hash,
                    err
                ),
            }
        }
        result
    }

    pub fn destroy_shader_module(&self, shader: ShaderModule) {
        unsafe { self.device.destroy_shader_module(shader, None) }
    }

    pub fn create_framebuffer(&self, create_info: &FramebufferCreateInfo) -> VkResult<Framebuffer> {
        #[cfg(test)]
        if let Some(remaining) = self.framebuffer_failure_after.get() {
            self.framebuffer_failure_after.set(remaining.checked_sub(1));
            if remaining == 0 {
                return Err(ash::vk::Result::ERROR_OUT_OF_DEVICE_MEMORY);
            }
        }
        let framebuffer = unsafe { self.device.create_framebuffer(create_info, None)? };
        #[cfg(test)]
        self.live_framebuffers.set(self.live_framebuffers.get() + 1);
        Ok(framebuffer)
    }

    pub fn destroy_framebuffer(&self, framebuffer: Framebuffer) {
        #[cfg(test)]
        if framebuffer != Framebuffer::null() {
            self.live_framebuffers.set(self.live_framebuffers.get() - 1);
        }
        unsafe { self.device.destroy_framebuffer(framebuffer, None) }
    }

    #[cfg(test)]
    pub(super) fn fail_framebuffer_creation_after(&self, remaining: usize) {
        self.framebuffer_failure_after.set(Some(remaining));
    }

    #[cfg(test)]
    pub(super) fn live_framebuffers(&self) -> usize {
        self.live_framebuffers.get()
    }

    pub fn create_semaphore(&self, create_info: &SemaphoreCreateInfo) -> VkResult<Semaphore> {
        unsafe { self.device.create_semaphore(create_info, None) }
    }

    pub fn destroy_semaphore(&self, semaphore: Semaphore) {
        unsafe {
            self.device.destroy_semaphore(semaphore, None);
        }
    }

    pub fn create_fence(&self, signaled: bool) -> VkResult<Fence> {
        let flags = if signaled {
            ash::vk::FenceCreateFlags::SIGNALED
        } else {
            ash::vk::FenceCreateFlags::empty()
        };
        let info = ash::vk::FenceCreateInfo::default().flags(flags);
        unsafe { self.device.create_fence(&info, None) }
    }

    pub fn destroy_fence(&self, fence: Fence) {
        unsafe { self.device.destroy_fence(fence, None) }
    }

    pub fn wait_for_fences(
        &self,
        fences: &[Fence],
        wait_all: bool,
        timeout_ns: u64,
    ) -> VkResult<()> {
        unsafe { self.device.wait_for_fences(fences, wait_all, timeout_ns) }
    }

    pub fn reset_fences(&self, fences: &[Fence]) -> VkResult<()> {
        unsafe { self.device.reset_fences(fences) }
    }

    pub fn wait_idle(&self) {
        unsafe { self.device.device_wait_idle().unwrap() }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        log::debug!("Destroying Device");
        unsafe {
            let cache = self.pipeline_cache.get();
            if cache != PipelineCache::null() {
                if let Some(path) = self.pipeline_cache_path.as_ref() {
                    match self.device.get_pipeline_cache_data(cache) {
                        Ok(bytes) if !bytes.is_empty() => {
                            if let Some(parent) = path.parent() {
                                let _ = std::fs::create_dir_all(parent);
                            }
                            if let Err(e) = std::fs::write(path, &bytes) {
                                log::warn!(
                                    "Failed to persist vk::PipelineCache to {:?}: {:?}",
                                    path,
                                    e
                                );
                            }
                        }
                        Ok(_) => (),
                        Err(e) => log::warn!("get_pipeline_cache_data failed: {:?}", e),
                    }
                }
                self.device.destroy_pipeline_cache(cache, None);
            }
            if self.owned {
                self.device.destroy_device(None);
            }
        }
    }
}

const DEFAULT_PIPELINE_CACHE_NAMESPACE: &str = "radiance";

/// Determine where to persist the on-disk `vk::PipelineCache` blob.
///
/// Order of preference:
/// 1. `RADIANCE_PIPELINE_CACHE_DIR` — explicit override for tests / CI.
/// 2. Platform user cache dir under `namespace` (defaults to `"radiance"`):
///    - Windows: `%LOCALAPPDATA%\<namespace>\pipeline_cache.bin`
///    - macOS:   `$HOME/Library/Caches/<namespace>/pipeline_cache.bin`
///    - Other:   `$XDG_CACHE_HOME/<namespace>/pipeline_cache.bin`
///              or `$HOME/.cache/<namespace>/pipeline_cache.bin` as fallback.
/// 3. Returns `None` if no sensible location can be derived; in that case
///    the cache is still used in-process but isn't persisted across runs.
fn pipeline_cache_disk_path(namespace: &str) -> Option<PathBuf> {
    if let Ok(override_dir) = std::env::var("RADIANCE_PIPELINE_CACHE_DIR") {
        return Some(PathBuf::from(override_dir).join("pipeline_cache.bin"));
    }

    let base: PathBuf = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?
    } else if cfg!(any(target_os = "macos", target_os = "ios")) {
        std::env::var_os("HOME")
            .map(PathBuf::from)?
            .join("Library")
            .join("Caches")
    } else if cfg!(ohos) {
        // HarmonyOS apps are sandboxed: there is no usable HOME/XDG cache
        // directory. The host passes a writable directory via RADIANCE_DATA_DIR.
        PathBuf::from(std::env::var_os("RADIANCE_DATA_DIR")?)
    } else if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
        PathBuf::from(xdg)
    } else {
        std::env::var_os("HOME").map(PathBuf::from)?.join(".cache")
    };

    Some(base.join(namespace).join("pipeline_cache.bin"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_cache_path_uses_requested_namespace() {
        if std::env::var_os("RADIANCE_PIPELINE_CACHE_DIR").is_some() {
            return;
        }
        let default_path =
            pipeline_cache_disk_path(DEFAULT_PIPELINE_CACHE_NAMESPACE).expect("default cache path");
        assert!(default_path.ends_with(PathBuf::from("radiance").join("pipeline_cache.bin")));

        let custom_path = pipeline_cache_disk_path("custom_host").expect("custom cache path");
        assert!(custom_path.ends_with(PathBuf::from("custom_host").join("pipeline_cache.bin")));
    }
}
