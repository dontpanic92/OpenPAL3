use ash::prelude::VkResult;
use ash::vk;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::rendering::UploadBatchError;

use super::buffer::{Buffer, BufferAllocation};
use super::device::Device;
use super::image::ImageAllocation;

/// Flush an active upload batch automatically once staged host memory reaches
/// this threshold so loading a huge scene never exhausts host-visible memory.
const BATCH_STAGING_FLUSH_BYTES: u64 = 128 * 1024 * 1024;

struct UploadBatch {
    command_buffer: vk::CommandBuffer,
    uploads: Vec<(Buffer, UploadDestination)>,
    staged_bytes: u64,
    depth: usize,
}

pub(super) enum UploadDestination {
    Buffer { _owner: Rc<BufferAllocation> },
    Image { _owner: Rc<ImageAllocation> },
}

/// RAII owner for a Vulkan command pool shared by every dependent
/// [`AdhocCommandRunner`] (and transitively [`super::factory::VulkanComponentFactory`]).
/// Ensures the command pool is destroyed only after the final dependent reference
/// is released, even if the parent renderer has already been dropped.
pub struct OwnedCommandPool {
    pool: vk::CommandPool,
    device: Rc<Device>,
}

impl OwnedCommandPool {
    pub fn new(device: Rc<Device>, queue_family_index: u32) -> VkResult<Self> {
        Self::with_flags(
            device,
            queue_family_index,
            vk::CommandPoolCreateFlags::empty(),
        )
    }

    pub(super) fn with_flags(
        device: Rc<Device>,
        queue_family_index: u32,
        flags: vk::CommandPoolCreateFlags,
    ) -> VkResult<Self> {
        let pool = device.create_command_pool(
            &vk::CommandPoolCreateInfo::default()
                .queue_family_index(queue_family_index)
                .flags(flags),
        )?;
        Ok(Self { pool, device })
    }

    pub fn vk_command_pool(&self) -> vk::CommandPool {
        self.pool
    }
}

impl Drop for OwnedCommandPool {
    fn drop(&mut self) {
        let _ = unsafe { self.device.vk_device().device_wait_idle() };
        self.device.destroy_command_pool(self.pool);
    }
}

pub struct AdhocCommandRunner {
    batch: RefCell<Option<UploadBatch>>,
    retryable_batch: RefCell<Option<UploadBatch>>,
    failed_batch: Cell<Option<vk::Result>>,
    #[cfg(test)]
    fail_next_batch_submit: Cell<Option<vk::Result>>,
    #[cfg(test)]
    reject_next_batch_queue_submit: Cell<Option<vk::Result>>,
    queue: vk::Queue,
    command_pool: vk::CommandPool,
    _owned_pool: Option<Rc<OwnedCommandPool>>,
    device: Rc<Device>,
    host_uploads: Option<RefCell<HostUploads>>,
    glyph_uploads: bool,
}

struct HostUploads {
    command_buffer: Option<vk::CommandBuffer>,
    staging: Vec<(Buffer, UploadDestination)>,
    batch_depth: usize,
}

impl AdhocCommandRunner {
    pub(super) fn for_glyph_uploads(self: &Rc<Self>) -> Rc<Self> {
        if self.host_uploads.is_some() {
            return self.clone();
        }
        let mut runner = match &self._owned_pool {
            Some(pool) => Self::new_with_owned_pool(self.device.clone(), pool.clone(), self.queue),
            None => Self::new(self.device.clone(), self.command_pool, self.queue),
        };
        runner.glyph_uploads = true;
        Rc::new(runner)
    }

    pub fn new(device: Rc<Device>, command_pool: vk::CommandPool, queue: vk::Queue) -> Self {
        Self {
            device,
            command_pool,
            _owned_pool: None,
            host_uploads: None,
            glyph_uploads: false,
            queue,
            batch: RefCell::new(None),
            retryable_batch: RefCell::new(None),
            failed_batch: Cell::new(None),
            #[cfg(test)]
            fail_next_batch_submit: Cell::new(None),
            #[cfg(test)]
            reject_next_batch_queue_submit: Cell::new(None),
        }
    }

    pub fn new_with_owned_pool(
        device: Rc<Device>,
        owned_pool: Rc<OwnedCommandPool>,
        queue: vk::Queue,
    ) -> Self {
        let command_pool = owned_pool.vk_command_pool();
        Self {
            device,
            command_pool,
            _owned_pool: Some(owned_pool),
            host_uploads: None,
            glyph_uploads: false,
            queue,
            batch: RefCell::new(None),
            retryable_batch: RefCell::new(None),
            failed_batch: Cell::new(None),
            #[cfg(test)]
            fail_next_batch_submit: Cell::new(None),
            #[cfg(test)]
            reject_next_batch_queue_submit: Cell::new(None),
        }
    }

    pub(super) fn hosted(device: Rc<Device>, initialization: vk::CommandBuffer) -> Self {
        let mut runner = Self::new(device, vk::CommandPool::null(), vk::Queue::null());
        runner.host_uploads = Some(RefCell::new(HostUploads {
            command_buffer: Some(initialization),
            staging: Vec::new(),
            batch_depth: 0,
        }));
        runner
    }

    pub(super) fn finish_host_uploads(&self) {
        if let Some(uploads) = &self.host_uploads {
            if let Some(cb) = uploads.borrow_mut().command_buffer.take() {
                self.device.cmd_pipeline_barrier(
                    cb,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::VERTEX_INPUT,
                    vk::DependencyFlags::empty(),
                    &[vk::MemoryBarrier::default()
                        .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                        .dst_access_mask(
                            vk::AccessFlags::INDEX_READ | vk::AccessFlags::VERTEX_ATTRIBUTE_READ,
                        )],
                    &[],
                    &[],
                );
            }
        }
    }

    pub(super) fn release_host_staging(&self) {
        if let Some(uploads) = &self.host_uploads {
            uploads.borrow_mut().staging.clear();
        }
    }

    fn allocate_and_begin_primary(&self) -> VkResult<vk::CommandBuffer> {
        if self.host_uploads.is_some() {
            return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
        }
        let allocation_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(self.command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        let command_buffers = self.device.allocate_command_buffers(&allocation_info)?;
        let cb = command_buffers[0];
        let begin_info = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        if let Err(error) = self.device.begin_command_buffer(cb, &begin_info) {
            self.device.free_command_buffers(self.command_pool, &[cb]);
            return Err(error);
        }
        Ok(cb)
    }

    fn submit_and_free(&self, cb: vk::CommandBuffer) -> VkResult<()> {
        let command_buffers = [cb];
        let submit_info = vk::SubmitInfo::default().command_buffers(&command_buffers);
        let result = (|| {
            self.device.end_command_buffer(cb)?;
            let fence = self.device.create_fence(false)?;
            let result = self
                .device
                .queue_submit(self.queue, &[submit_info], fence)
                .and_then(|()| self.wait_for_upload_submission(fence));
            self.device.destroy_fence(fence);
            result
        })();
        self.device
            .free_command_buffers(self.command_pool, &command_buffers);
        result
    }

    fn wait_for_upload_submission(&self, fence: vk::Fence) -> VkResult<()> {
        if self.glyph_uploads {
            crate::perf::count("ui.glyph_upload_submissions", 1);
        }
        self.wait_for_submission(fence)
    }

    fn wait_for_submission(&self, fence: vk::Fence) -> VkResult<()> {
        let result = self.device.wait_for_fences(&[fence], true, u64::MAX);
        if matches!(result, Ok(()) | Err(vk::Result::ERROR_DEVICE_LOST)) {
            return result;
        }

        // A failed wait does not retire a submission. Poll without allocating
        // until its fence signals or device loss permits resource teardown.
        loop {
            match unsafe { self.device.vk_device().get_fence_status(fence) } {
                Ok(true) => return result,
                Err(vk::Result::ERROR_DEVICE_LOST) => return Err(vk::Result::ERROR_DEVICE_LOST),
                _ => std::thread::sleep(std::time::Duration::from_millis(1)),
            }
        }
    }

    /// Begin a batched upload scope. Calls may nest; the command buffer is
    /// submitted and upload resources released when the matching outermost
    /// [`end_batch`](Self::end_batch) runs. Hosted uploads stay in the host's
    /// initialization recording until the host submits it.
    pub fn begin_batch(&self) -> VkResult<()> {
        if let Some(uploads) = &self.host_uploads {
            let mut uploads = uploads.borrow_mut();
            if uploads.command_buffer.is_none() {
                return Err(vk::Result::ERROR_FEATURE_NOT_PRESENT);
            }
            uploads.batch_depth += 1;
            return Ok(());
        }
        self.recover_upload_batches()?;
        let mut slot = self.batch.borrow_mut();
        if let Some(batch) = slot.as_mut() {
            batch.depth += 1;
            return Ok(());
        }
        let cb = self.allocate_and_begin_primary()?;
        *slot = Some(UploadBatch {
            command_buffer: cb,
            uploads: Vec::new(),
            staged_bytes: 0,
            depth: 1,
        });
        Ok(())
    }

    /// End a batched upload scope, submitting and waiting when depth reaches 0.
    pub fn end_batch(&self) -> VkResult<()> {
        if let Some(uploads) = &self.host_uploads {
            let mut uploads = uploads.borrow_mut();
            uploads.batch_depth = uploads.batch_depth.saturating_sub(1);
            return Ok(());
        }
        let finished = {
            let mut slot = self.batch.borrow_mut();
            let Some(batch) = slot.as_mut() else {
                return self.check_upload_batches();
            };
            batch.depth -= 1;
            if batch.depth > 0 {
                return self.check_upload_batches();
            }
            slot.take().unwrap()
        };
        self.flush_batch(finished, true)
    }

    pub(super) fn check_upload_batches(&self) -> VkResult<()> {
        self.failed_batch.get().map_or(Ok(()), Err)
    }

    fn recover_upload_batches(&self) -> VkResult<()> {
        let retry = self.retryable_batch.borrow_mut().take();
        if let Some(batch) = retry {
            return self.submit_closed_batch(batch, true);
        }
        self.check_upload_batches()
    }

    pub(super) fn prepare_uploads_for_render(&self) -> Result<(), UploadBatchError> {
        if self.batch.borrow().is_some()
            || self
                .host_uploads
                .as_ref()
                .is_some_and(|uploads| uploads.borrow().batch_depth != 0)
        {
            return Err(UploadBatchError::StillOpen);
        }
        self.recover_upload_batches()
            .map_err(|error| UploadBatchError::Finish(error.to_string()))
    }

    pub(super) fn check_upload_creation(&self) -> VkResult<()> {
        self.check_upload_batches().or_else(|error| {
            if self.batch.borrow().is_some() {
                Ok(())
            } else {
                Err(error)
            }
        })
    }

    #[cfg(test)]
    pub(super) fn fail_next_batch_submit(&self, error: vk::Result) {
        self.fail_next_batch_submit.set(Some(error));
    }

    #[cfg(test)]
    pub(super) fn reject_next_batch_queue_submit(&self) {
        self.reject_next_batch_queue_submit
            .set(Some(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY));
    }

    #[cfg(test)]
    pub(super) fn force_batch_rollover_on_next_upload(&self) {
        self.batch.borrow_mut().as_mut().unwrap().staged_bytes = BATCH_STAGING_FLUSH_BYTES - 1;
    }

    fn flush_batch(&self, batch: UploadBatch, allow_retry: bool) -> VkResult<()> {
        let result = self.check_upload_batches();
        if batch.uploads.is_empty() {
            self.device
                .free_command_buffers(self.command_pool, &[batch.command_buffer]);
            return result;
        }
        #[cfg(test)]
        let result = result.and_then(|()| self.fail_next_batch_submit.take().map_or(Ok(()), Err));
        if let Err(error) =
            result.and_then(|()| self.device.end_command_buffer(batch.command_buffer))
        {
            self.device
                .free_command_buffers(self.command_pool, &[batch.command_buffer]);
            self.failed_batch.set(Some(error));
            return Err(error);
        }
        self.submit_closed_batch(batch, allow_retry)
    }

    fn submit_closed_batch(&self, batch: UploadBatch, allow_retry: bool) -> VkResult<()> {
        let commands = [batch.command_buffer];
        let submit = vk::SubmitInfo::default().command_buffers(&commands);
        let mut rejected = true;
        let result = (|| {
            let fence = self.device.create_fence(false)?;
            #[cfg(test)]
            let injected = self.reject_next_batch_queue_submit.take();
            #[cfg(not(test))]
            let injected = None;
            let result = injected
                .map_or_else(
                    || self.device.queue_submit(self.queue, &[submit], fence),
                    Err,
                )
                .and_then(|()| {
                    rejected = false;
                    self.wait_for_upload_submission(fence)
                });
            self.device.destroy_fence(fence);
            result
        })();
        self.failed_batch.set(result.err());
        // Vulkan guarantees an OOM-rejected submit leaves the command buffer
        // and its resources unaffected. Only retry a complete outer batch.
        if allow_retry
            && rejected
            && matches!(
                result,
                Err(vk::Result::ERROR_OUT_OF_HOST_MEMORY | vk::Result::ERROR_OUT_OF_DEVICE_MEMORY)
            )
        {
            *self.retryable_batch.borrow_mut() = Some(batch);
        } else {
            self.device
                .free_command_buffers(self.command_pool, &commands);
        }
        result
    }

    /// Record a synchronous one-shot command buffer (submits and waits
    /// immediately). Safe for callers that read back results or borrow
    /// stack-local buffers.
    pub fn run_commands_one_shot<F: FnOnce(&Rc<Device>, &vk::CommandBuffer)>(
        &self,
        record_command: F,
    ) -> VkResult<()> {
        self.try_run_commands_one_shot(|device, cb| {
            record_command(device, cb);
            Ok(())
        })
    }

    pub(super) fn try_run_commands_one_shot(
        &self,
        record_command: impl FnOnce(&Rc<Device>, &vk::CommandBuffer) -> VkResult<()>,
    ) -> VkResult<()> {
        let cb = self.allocate_and_begin_primary()?;
        if let Err(error) = record_command(&self.device, &cb) {
            self.device.free_command_buffers(self.command_pool, &[cb]);
            return Err(error);
        }
        self.submit_and_free(cb)
    }

    /// Record an upload command that consumes an owned staging `Buffer`.
    /// When inside a [`begin_batch`](Self::begin_batch) scope, commands are
    /// appended to the active batch command buffer. Both allocations stay
    /// alive until the batch flushes (avoiding per-upload queue waits).
    /// Outside a batch scope, executes as a synchronous one-shot submission.
    pub(super) fn run_commands_batched_with_staging<
        F: FnOnce(&Rc<Device>, &vk::CommandBuffer, &Buffer),
    >(
        &self,
        staging: Buffer,
        destination: UploadDestination,
        record_command: F,
    ) -> VkResult<()> {
        if let Some(uploads) = &self.host_uploads {
            let mut uploads = uploads.borrow_mut();
            let cb = uploads
                .command_buffer
                .ok_or(vk::Result::ERROR_FEATURE_NOT_PRESENT)?;
            record_command(&self.device, &cb, &staging);
            uploads.staging.push((staging, destination));
            return Ok(());
        }
        let old = {
            let mut slot = self.batch.borrow_mut();
            if let Some(batch) = slot.as_mut() {
                if self.failed_batch.get().is_some() {
                    // Resources are provisional until the outer scope finishes.
                    return Ok(());
                }
                let staged_bytes = batch.staged_bytes + staging.size();
                if staged_bytes >= BATCH_STAGING_FLUSH_BYTES {
                    let depth = batch.depth;
                    let next_cb = match self.allocate_and_begin_primary() {
                        Ok(cb) => cb,
                        Err(error) => {
                            self.failed_batch.set(Some(error));
                            return Ok(());
                        }
                    };
                    record_command(&self.device, &batch.command_buffer, &staging);
                    batch.uploads.push((staging, destination));
                    std::mem::replace(
                        batch,
                        UploadBatch {
                            command_buffer: next_cb,
                            uploads: Vec::new(),
                            staged_bytes: 0,
                            depth,
                        },
                    )
                } else {
                    self.check_upload_batches()?;
                    record_command(&self.device, &batch.command_buffer, &staging);
                    batch.staged_bytes = staged_bytes;
                    batch.uploads.push((staging, destination));
                    return Ok(());
                }
            } else {
                drop(slot);
                let cb = self.allocate_and_begin_primary()?;
                record_command(&self.device, &cb, &staging);
                let res = self.submit_and_free(cb);
                drop((staging, destination));
                return res;
            }
        };

        // Report rollover failures when the scope closes, just like the final
        // submit, even if the caller uses an infallible mesh creation API.
        let _ = self.flush_batch(old, false);
        Ok(())
    }

    pub fn device(&self) -> &Rc<Device> {
        &self.device
    }

    pub fn command_pool(&self) -> vk::CommandPool {
        self.command_pool
    }

    pub fn queue(&self) -> vk::Queue {
        self.queue
    }
}

impl Drop for AdhocCommandRunner {
    fn drop(&mut self) {
        for batch in [
            self.batch.get_mut().take(),
            self.retryable_batch.get_mut().take(),
        ]
        .into_iter()
        .flatten()
        {
            self.device
                .free_command_buffers(self.command_pool, &[batch.command_buffer]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendering::texture::TextureStore;
    use crate::rendering::vulkan::{
        allocator::DeviceAllocator, buffer::BufferType, creation_helpers, instance::Instance,
        texture::VulkanTexture,
    };

    #[test]
    #[ignore = "requires a Vulkan device"]
    fn upload_batch_retains_dropped_destinations_until_flush_or_discard() {
        enum Finish {
            EndBatch,
            Rollover,
            Discard,
        }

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
        let pool = Rc::new(OwnedCommandPool::new(device.clone(), family).unwrap());
        let queue = device.get_device_queue(family, 0);
        for finish in [Finish::EndBatch, Finish::Rollover, Finish::Discard] {
            let runner = Rc::new(AdhocCommandRunner::new_with_owned_pool(
                device.clone(),
                pool.clone(),
                queue,
            ));
            runner.begin_batch().unwrap();
            runner.begin_batch().unwrap();
            let buffer = Buffer::new_device_buffer_with_data(
                &allocator,
                BufferType::Vertex,
                &[0u32; 4],
                &runner,
            )
            .unwrap();
            let texture = if matches!(finish, Finish::Rollover) {
                let definition =
                    TextureStore::get_or_create_raw_mip_chain("upload-batch-retention", || {
                        Ok(vec![
                            image::RgbaImage::new(2, 2),
                            image::RgbaImage::new(1, 1),
                        ])
                    })
                    .unwrap();
                VulkanTexture::new(&definition, &device, &allocator, &runner).unwrap()
            } else {
                VulkanTexture::from_buffer(&[255; 16], 0, 2, 2, &device, &allocator, &runner)
                    .unwrap()
            };
            let (buffer_owner, image_owner) = {
                let batch = runner.batch.borrow();
                let uploads = &batch.as_ref().unwrap().uploads;
                let UploadDestination::Buffer { _owner: buffer } = &uploads[0].1 else {
                    unreachable!()
                };
                let UploadDestination::Image { _owner: image } = &uploads[1].1 else {
                    unreachable!()
                };
                (Rc::downgrade(buffer), Rc::downgrade(image))
            };
            drop((texture, buffer));
            runner.end_batch().unwrap();
            assert!(buffer_owner.upgrade().is_some() && image_owner.upgrade().is_some());
            match finish {
                Finish::EndBatch => runner.end_batch().unwrap(),
                Finish::Rollover => {
                    // Exercise the rollover path without allocating 128 MiB.
                    runner.force_batch_rollover_on_next_upload();
                    Buffer::new_device_buffer_with_data(
                        &allocator,
                        BufferType::Vertex,
                        &[0u32; 4],
                        &runner,
                    )
                    .unwrap();
                    assert!(buffer_owner.upgrade().is_none() && image_owner.upgrade().is_none());
                    runner.end_batch().unwrap();
                }
                Finish::Discard => drop(runner),
            }
            assert!(buffer_owner.upgrade().is_none() && image_owner.upgrade().is_none());
        }
    }
}
