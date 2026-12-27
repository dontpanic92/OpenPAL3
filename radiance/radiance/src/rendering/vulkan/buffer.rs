use super::adhoc_command_runner::AdhocCommandRunner;
use ash::prelude::VkResult;
use ash::vk;
use std::error::Error;
use std::mem::size_of;
use std::ptr::NonNull;
use std::rc::Rc;
use vk_mem::Alloc;

pub enum BufferType {
    Index = 0,
    Vertex = 1,
    Uniform = 2,
}

impl BufferType {
    pub fn to_buffer_usage(&self) -> vk::BufferUsageFlags {
        match self {
            BufferType::Index => vk::BufferUsageFlags::INDEX_BUFFER,
            BufferType::Vertex => vk::BufferUsageFlags::VERTEX_BUFFER,
            BufferType::Uniform => vk::BufferUsageFlags::UNIFORM_BUFFER,
        }
    }
}

pub struct Buffer {
    allocator: Rc<vk_mem::Allocator>,
    buffer: vk::Buffer,
    allocation: vk_mem::Allocation,
    mapped: Option<(NonNull<u8>, bool)>,
    buffer_size: u64,
    element_size: usize,
    element_count: u32,
}

impl Buffer {
    pub fn new_staging_buffer_with_data<T>(
        allocator: &Rc<vk_mem::Allocator>,
        data: &[T],
    ) -> Result<Self, Box<dyn Error>> {
        let mut staging_buffer = Buffer::new_buffer(
            allocator,
            size_of::<T>(),
            data.len(),
            vk::BufferUsageFlags::TRANSFER_SRC,
            vk_mem::MemoryUsage::AutoPreferHost,
        )?;

        staging_buffer.copy_memory_from(data);
        Ok(staging_buffer)
    }

    /// Allocate a host-visible staging buffer destined for `TRANSFER_DST`
    /// — the GPU writes into it (e.g. `vkCmdCopyImageToBuffer` for
    /// framebuffer readback) and the CPU reads via [`Self::read_into_vec`].
    pub fn new_staging_dst(
        allocator: &Rc<vk_mem::Allocator>,
        byte_count: usize,
    ) -> Result<Self, Box<dyn Error>> {
        Self::new_buffer(
            allocator,
            1,
            byte_count,
            vk::BufferUsageFlags::TRANSFER_DST,
            vk_mem::MemoryUsage::AutoPreferHost,
        )
    }

    pub fn new_dynamic_buffer_with_data<T>(
        allocator: &Rc<vk_mem::Allocator>,
        buffer_type: BufferType,
        data: &[T],
    ) -> Result<Self, Box<dyn Error>> {
        let mut dynamic_buffer = Buffer::new_buffer(
            allocator,
            size_of::<T>(),
            data.len(),
            buffer_type.to_buffer_usage(),
            vk_mem::MemoryUsage::Auto,
        )?;

        dynamic_buffer.try_copy_memory_from(data)?;
        Ok(dynamic_buffer)
    }

    pub fn new_dynamic_buffer(
        allocator: &Rc<vk_mem::Allocator>,
        buffer_type: BufferType,
        element_size: usize,
        element_count: usize,
    ) -> Result<Self, Box<dyn Error>> {
        Self::new_buffer(
            allocator,
            element_size,
            element_count,
            buffer_type.to_buffer_usage(),
            vk_mem::MemoryUsage::Auto,
        )
    }

    pub fn new_device_buffer_with_data<T>(
        allocator: &Rc<vk_mem::Allocator>,
        buffer_type: BufferType,
        data: &[T],
        command_runner: &AdhocCommandRunner,
    ) -> Result<Self, Box<dyn Error>> {
        let staging_buffer = Buffer::new_staging_buffer_with_data(allocator, data)?;

        let flags = match buffer_type {
            BufferType::Index => vk::BufferUsageFlags::INDEX_BUFFER,
            BufferType::Vertex => vk::BufferUsageFlags::VERTEX_BUFFER,
            BufferType::Uniform => vk::BufferUsageFlags::UNIFORM_BUFFER,
        };

        let buffer = Buffer::new_buffer(
            allocator,
            size_of::<T>(),
            data.len(),
            flags | vk::BufferUsageFlags::TRANSFER_DST,
            vk_mem::MemoryUsage::AutoPreferDevice,
        )?;

        let dst_vk_buffer = buffer.buffer;
        command_runner.run_commands_batched_with_staging(
            staging_buffer,
            |device, &command_buffer, src_buffer| {
                let copy_region = vk::BufferCopy::default().size(src_buffer.buffer_size);
                device.cmd_copy_buffer(
                    command_buffer,
                    src_buffer.buffer,
                    dst_vk_buffer,
                    &[copy_region],
                );
            },
        )?;
        Ok(buffer)
    }

    pub fn vk_buffer(&self) -> vk::Buffer {
        self.buffer
    }

    pub fn element_count(&self) -> u32 {
        self.element_count
    }

    pub fn element_size(&self) -> usize {
        self.element_size
    }

    pub fn size(&self) -> u64 {
        self.buffer_size
    }

    fn new_buffer(
        allocator: &Rc<vk_mem::Allocator>,
        element_size: usize,
        element_count: usize,
        buffer_usage: vk::BufferUsageFlags,
        memory_usage: vk_mem::MemoryUsage,
    ) -> Result<Self, Box<dyn Error>> {
        let buffer_size = (element_count as u64)
            .checked_mul(element_size as u64)
            .filter(|_| u32::try_from(element_count).is_ok())
            .ok_or(vk::Result::ERROR_OUT_OF_HOST_MEMORY)?;
        let (buffer, allocation) = {
            let allcation_create_info = vk_mem::AllocationCreateInfo {
                usage: memory_usage,
                flags: if memory_usage == vk_mem::MemoryUsage::Auto
                    || memory_usage == vk_mem::MemoryUsage::AutoPreferHost
                {
                    vk_mem::AllocationCreateFlags::MAPPED
                        | vk_mem::AllocationCreateFlags::HOST_ACCESS_RANDOM
                } else {
                    vk_mem::AllocationCreateFlags::empty()
                },
                ..Default::default()
            };

            let buffer_create_info = vk::BufferCreateInfo::default()
                .sharing_mode(vk::SharingMode::EXCLUSIVE)
                .usage(buffer_usage)
                .size(buffer_size);

            unsafe { allocator.create_buffer(&buffer_create_info, &allcation_create_info) }?
        };

        // VMA keeps MAPPED allocations mapped for their lifetime. This
        // allocator never defragments live buffers.
        let mapped = if matches!(
            memory_usage,
            vk_mem::MemoryUsage::Auto | vk_mem::MemoryUsage::AutoPreferHost
        ) {
            let info = allocator.get_allocation_info(&allocation);
            NonNull::new(info.mapped_data.cast::<u8>()).map(|ptr| {
                let flags = unsafe { allocator.get_memory_properties() }.memory_types
                    [info.memory_type as usize]
                    .property_flags;
                (ptr, flags.contains(vk::MemoryPropertyFlags::HOST_COHERENT))
            })
        } else {
            None
        };

        Ok(Self {
            allocator: allocator.clone(),
            buffer,
            allocation,
            mapped,
            buffer_size,
            element_size,
            element_count: element_count as u32,
        })
    }

    pub fn copy_from(
        &mut self,
        src_buffer: &Buffer,
        command_runner: &AdhocCommandRunner,
    ) -> VkResult<()> {
        command_runner.run_commands_one_shot(|device, &command_buffer| {
            let copy_region = vk::BufferCopy::default().size(src_buffer.buffer_size);
            device.cmd_copy_buffer(
                command_buffer,
                src_buffer.buffer,
                self.buffer,
                &[copy_region],
            );
        })
    }

    pub fn copy_memory_from<T>(&mut self, data: &[T]) {
        self.try_copy_memory_from(data).expect("copy mapped buffer");
    }

    pub fn try_copy_memory_from<T>(&mut self, data: &[T]) -> Result<(), Box<dyn Error>> {
        let size = data
            .len()
            .checked_mul(size_of::<T>())
            .filter(|&size| size as u64 <= self.buffer_size)
            .ok_or(vk::Result::ERROR_OUT_OF_HOST_MEMORY)?;
        self.try_map_memory_do(|dst| {
            unsafe { std::ptr::copy(data.as_ptr() as *const u8, dst, size) };
        })
    }

    pub fn map_memory_do<F: FnMut(*mut u8)>(&mut self, mut action: F) {
        self.try_map_memory_do(&mut action).expect("map buffer");
    }

    fn try_map_memory_do<F: FnMut(*mut u8)>(
        &mut self,
        mut action: F,
    ) -> Result<(), Box<dyn Error>> {
        if let Some((ptr, coherent)) = self.mapped {
            action(ptr.as_ptr());
            if !coherent {
                self.allocator
                    .flush_allocation(&self.allocation, 0, self.buffer_size)?;
            }
            return Ok(());
        }

        let dst = unsafe { self.allocator.map_memory(&mut self.allocation) }?;

        if dst.is_null() {
            unsafe { self.allocator.unmap_memory(&mut self.allocation) };
            return Err(vk::Result::ERROR_MEMORY_MAP_FAILED.into());
        }

        action(dst);

        let result = self
            .allocator
            .flush_allocation(&self.allocation, 0, self.buffer_size);
        unsafe {
            self.allocator.unmap_memory(&mut self.allocation);
        }
        result?;
        Ok(())
    }

    /// Map the buffer, copy `size` bytes from the mapping into a
    /// fresh `Vec<u8>`, then unmap. Caller is responsible for ensuring
    /// any GPU writes targeting the buffer have completed (typically
    /// by routing through `AdhocCommandRunner` or waiting on the
    /// device) before calling.
    pub fn read_into_vec(&mut self, size: usize) -> Vec<u8> {
        let src = unsafe { self.allocator.map_memory(&mut self.allocation).unwrap() };
        assert!(!src.is_null());
        self.allocator
            .invalidate_allocation(&self.allocation, 0, self.buffer_size)
            .expect("invalidate readback buffer");
        let mut out = vec![0u8; size];
        unsafe {
            std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), size);
            self.allocator.unmap_memory(&mut self.allocation);
        }
        out
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe {
            self.allocator
                .destroy_buffer(self.buffer, &mut self.allocation);
        }
    }
}
