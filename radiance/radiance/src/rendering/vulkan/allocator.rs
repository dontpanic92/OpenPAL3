use std::{ops::Deref, rc::Rc};

use ash::prelude::VkResult;

use super::device::Device;

pub struct DeviceAllocator {
    // VMA borrows Vulkan handles; it must be destroyed before the device.
    allocator: vk_mem::Allocator,
    device: Rc<Device>,
}

impl DeviceAllocator {
    pub(super) fn new(device: Rc<Device>) -> VkResult<Rc<Self>> {
        let info = vk_mem::AllocatorCreateInfo::new(
            device.instance().vk_instance(),
            device.vk_device(),
            device.physical_device(),
        );
        let allocator = unsafe { vk_mem::Allocator::new(info)? };
        Ok(Rc::new(Self { allocator, device }))
    }

    pub(super) fn belongs_to(&self, device: &Rc<Device>) -> bool {
        Rc::ptr_eq(&self.device, device)
    }
}

impl Deref for DeviceAllocator {
    type Target = vk_mem::Allocator;

    fn deref(&self) -> &Self::Target {
        &self.allocator
    }
}
