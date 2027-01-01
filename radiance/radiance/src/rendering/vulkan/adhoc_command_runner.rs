use ash::prelude::VkResult;
use ash::vk;
use std::cell::RefCell;
use std::rc::Rc;

use super::buffer::Buffer;
use super::device::Device;

/// Flush an active upload batch automatically once staged host memory reaches
/// this threshold so loading a huge scene never exhausts host-visible memory.
const BATCH_STAGING_FLUSH_BYTES: u64 = 128 * 1024 * 1024;

struct UploadBatch {
    command_buffer: vk::CommandBuffer,
    staging_buffers: Vec<Buffer>,
    staged_bytes: u64,
    depth: usize,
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
    queue: vk::Queue,
    command_pool: vk::CommandPool,
    _owned_pool: Option<Rc<OwnedCommandPool>>,
    device: Rc<Device>,
}

impl AdhocCommandRunner {
    pub fn new(device: Rc<Device>, command_pool: vk::CommandPool, queue: vk::Queue) -> Self {
        Self {
            device,
            command_pool,
            _owned_pool: None,
            queue,
            batch: RefCell::new(None),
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
            queue,
            batch: RefCell::new(None),
        }
    }

    fn allocate_and_begin_primary(&self) -> VkResult<vk::CommandBuffer> {
        let allocation_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(self.command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        let command_buffers = self.device.allocate_command_buffers(&allocation_info)?;
        let cb = command_buffers[0];
        let begin_info = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        self.device.begin_command_buffer(cb, &begin_info)?;
        Ok(cb)
    }

    fn submit_and_free(&self, cb: vk::CommandBuffer) -> VkResult<()> {
        self.device.end_command_buffer(cb)?;
        let command_buffers = [cb];
        let submit_info = vk::SubmitInfo::default().command_buffers(&command_buffers);
        self.device
            .queue_submit(self.queue, &[submit_info], vk::Fence::default())?;
        self.device.queue_wait_idle(self.queue)?;
        self.device
            .free_command_buffers(self.command_pool, &command_buffers);
        Ok(())
    }

    /// Begin a batched upload scope. Calls may nest; the command buffer is
    /// submitted and staging buffers freed when the matching outermost
    /// [`end_batch`](Self::end_batch) runs.
    pub fn begin_batch(&self) -> VkResult<()> {
        let mut slot = self.batch.borrow_mut();
        if let Some(batch) = slot.as_mut() {
            batch.depth += 1;
            return Ok(());
        }
        let cb = self.allocate_and_begin_primary()?;
        *slot = Some(UploadBatch {
            command_buffer: cb,
            staging_buffers: Vec::new(),
            staged_bytes: 0,
            depth: 1,
        });
        Ok(())
    }

    /// End a batched upload scope, submitting and waiting when depth reaches 0.
    pub fn end_batch(&self) -> VkResult<()> {
        let finished = {
            let mut slot = self.batch.borrow_mut();
            let Some(batch) = slot.as_mut() else {
                return Ok(());
            };
            batch.depth -= 1;
            if batch.depth > 0 {
                return Ok(());
            }
            slot.take()
        };
        if let Some(batch) = finished {
            let res = self.submit_and_free(batch.command_buffer);
            // Staging buffers drop here, strictly after queue_wait_idle.
            drop(batch.staging_buffers);
            return res;
        }
        Ok(())
    }

    /// Record a synchronous one-shot command buffer (submits and waits
    /// immediately). Safe for callers that read back results or borrow
    /// stack-local buffers.
    pub fn run_commands_one_shot<F: FnOnce(&Rc<Device>, &vk::CommandBuffer)>(
        &self,
        record_command: F,
    ) -> VkResult<()> {
        let cb = self.allocate_and_begin_primary()?;
        record_command(&self.device, &cb);
        self.submit_and_free(cb)
    }

    /// Record an upload command that consumes an owned staging `Buffer`.
    /// When inside a [`begin_batch`](Self::begin_batch) scope, commands are
    /// appended to the active batch command buffer and `staging` is retained
    /// until the batch flushes (avoiding per-upload `vkQueueWaitIdle` stalls).
    /// Outside a batch scope, executes as a synchronous one-shot submission.
    pub fn run_commands_batched_with_staging<
        F: FnOnce(&Rc<Device>, &vk::CommandBuffer, &Buffer),
    >(
        &self,
        staging: Buffer,
        record_command: F,
    ) -> VkResult<()> {
        let flush_batch = {
            let mut slot = self.batch.borrow_mut();
            if let Some(batch) = slot.as_mut() {
                record_command(&self.device, &batch.command_buffer, &staging);
                batch.staged_bytes += staging.size();
                batch.staging_buffers.push(staging);
                if batch.staged_bytes >= BATCH_STAGING_FLUSH_BYTES {
                    let depth = batch.depth;
                    let old = slot.take().unwrap();
                    let next_cb = self.allocate_and_begin_primary()?;
                    *slot = Some(UploadBatch {
                        command_buffer: next_cb,
                        staging_buffers: Vec::new(),
                        staged_bytes: 0,
                        depth,
                    });
                    Some(old)
                } else {
                    return Ok(());
                }
            } else {
                drop(slot);
                let cb = self.allocate_and_begin_primary()?;
                record_command(&self.device, &cb, &staging);
                let res = self.submit_and_free(cb);
                drop(staging);
                return res;
            }
        };

        if let Some(old) = flush_batch {
            let res = self.submit_and_free(old.command_buffer);
            drop(old.staging_buffers);
            return res;
        }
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
